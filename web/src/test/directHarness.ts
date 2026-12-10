import { DIRECT_PORTS } from '@/protocol'
import { DAEMON_ID, FakeHub, FakeSocket, setupClient } from './harness'

type DirectBehavior = 'accept' | 'refuse' | 'opening' | 'no-handshake'

export const PORT = DIRECT_PORTS[0]
export const SECOND_NODE = 'e'.repeat(32)
export const SECOND_PORT = PORT + 1

export function setupDirect(opts: { marked?: boolean; secondNode?: boolean; behavior?: DirectBehavior; tokenIssuedAtMs?: number; hub?: FakeHub; secondHub?: FakeHub } = {}) {
  const hub = opts.hub ?? new FakeHub({ rpc: { 'node.info': () => ({ direct: { port: PORT } }) } })
  const directSockets: FakeSocket[] = []
  const hubSockets: FakeSocket[] = []
  const relay = { behavior: opts.behavior ?? 'accept' }
  // 第二台节点用独立的 responder 和 Noise 会话。
  const second = opts.secondHub ?? new FakeHub()
  const state = setupClient({
    hub,
    tokenIssuedAtMs: opts.tokenIssuedAtMs,
    visible: () => true,
    wsFactory(url) {
      if (!url.startsWith('ws://127.0.0.1:')) {
        const ws = new FakeSocket(url, hub)
        hubSockets.push(ws)
        return ws
      }
      const anotherNode = opts.secondNode && new URL(url).port === String(SECOND_PORT)
      const mode = anotherNode ? 'accept' : relay.behavior
      const ws = new FakeSocket(url, {
        fromClient(sock, envelope) {
          if (mode !== 'accept') return
          if (anotherNode) second.fromClient(sock, { ...envelope, to: DAEMON_ID })
          else hub.fromClient(sock, envelope)
        },
      }, mode === 'accept' || mode === 'no-handshake')
      if (anotherNode) {
        const deliver = ws.deliver.bind(ws)
        ws.deliver = (env) => deliver({ ...env, from: SECOND_NODE })
      }
      directSockets.push(ws)
      if (mode === 'refuse') queueMicrotask(() => ws.serverClose(1006))
      return ws
    },
  })
  if (opts.marked) state.storage.direct.set(DAEMON_ID, { node_id: DAEMON_ID, port: PORT, enabled_at_ms: 1 })
  if (opts.secondNode) {
    state.storage.nodes.set(SECOND_NODE, { node_id: SECOND_NODE, name: 'second', public_key: second.daemonKp.public, paired_at: 2, last_seen: 1 })
    state.storage.direct.set(SECOND_NODE, { node_id: SECOND_NODE, port: SECOND_PORT, enabled_at_ms: 1 })
  }
  const disabled = { count: 0 }
  const { client, nodeStates, hubStates, ready, notes, notifies, drops } = state
  client.setSink({
    hub: (snap) => hubStates.push(snap),
    node: (snap) => nodeStates.push(snap),
    nodeReady: (id) => ready.push(id),
    notification: (id, m, p) => notes.push([id, m, p]),
    notify: (id, body) => notifies.push([id, body]),
    dropped: (reason, node) => drops.push([reason, node]),
    directDisabled: () => { disabled.count++ },
  })
  return { ...state, directSockets, hubSockets, relay, disabled }
}
