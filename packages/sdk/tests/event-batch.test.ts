// `session.events`：daemon 把累积的 delta 事件放进一条通知。SDK 把它当作依次到达的 `session.event`：
// 每个 seq 一次、按序；只交给打开着的会话；形状不对的元素丢掉，不影响同批的其余事件和连接。
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { connect, type SessionEvent, type StreamEvent } from '../src/index.js'
import { FAST, cryptoImpls, startEnv, until } from './harness.js'

for (const impl of cryptoImpls) {
  describe(`事件批（${impl.label}）`, () => {
    it('a batch yields the same events as individual notifications, in order, once each', async () => {
      const crypto = await impl.load()
      const env = await startEnv(crypto)
      try {
        await env.pair()
        const node = await connect(env.url, {
          storage: env.storage,
          crypto,
          node: 'fake-node',
          ...FAST,
        })
        try {
          const session = await node.sessions.create({ agent: 'mock' })
          const got: StreamEvent[] = []
          void (async () => {
            for await (const ev of session.events()) got.push(ev)
          })().catch(() => undefined)
          await until(
            () => env.daemon.requests.some((r) => r.method === 'session.watch'),
            3000,
            'watch',
          )
          const peer = [...env.daemon.peers.keys()][0]!

          env.daemon.batchEvents = true
          const sent = [1, 2, 3, 4].map((n) =>
            env.daemon.emitEvent(session.id, { type: 'text_delta', text: `d${n}` }),
          )
          env.daemon.emitEvent(session.id, { type: 'text_done' })
          await until(() => got.length === 5, 3000, 'the batched events')
          assert.deepEqual(
            got.map((e) => e.seq),
            [...sent, sent[3]! + 1],
          )
          assert.deepEqual(
            got.map((e) => e.type),
            ['text_delta', 'text_delta', 'text_delta', 'text_delta', 'text_done'],
          )

          // 两个会话的事件交错在同一批里：各自按自己的 seq 序收到，互不串
          const other = await node.sessions.create({ agent: 'mock' })
          const otherGot: StreamEvent[] = []
          void (async () => {
            for await (const ev of other.events()) otherGot.push(ev)
          })().catch(() => undefined)
          await until(
            () => env.daemon.requests.filter((r) => r.method === 'session.watch').length >= 2,
            3000,
            'the second watch',
          )
          const mixedA: number[] = []
          const mixedB: number[] = []
          for (let n = 0; n < 3; n++) {
            mixedA.push(env.daemon.emitEvent(session.id, { type: 'text_delta', text: `a${n}` }))
            mixedB.push(env.daemon.emitEvent(other.id, { type: 'thinking_delta', text: `b${n}` }))
          }
          env.daemon.emitEvent(other.id, { type: 'text_done' })
          await until(() => got.length === 8 && otherGot.length === 4, 3000, 'both sessions')
          assert.deepEqual(
            got.slice(5).map((e) => e.seq),
            mixedA,
          )
          assert.deepEqual(
            otherGot.slice(0, 3).map((e) => e.seq),
            mixedB,
          )
          assert.ok(otherGot.every((e) => e.type === 'thinking_delta' || e.type === 'text_done'))

          // 畸形的批：不是数组 / 元素不是事件 / 别的会话 / 重复的 seq：各自丢掉，其余照收，连接还在
          const seq = mixedA[2]! + 1
          const good = (n: number): SessionEvent => ({
            session_id: session.id,
            seq: n,
            ts_ms: 1,
            event: { type: 'text_delta', text: `g${n}` },
          })
          env.daemon.sendRawBatch(peer, { events: 'nope' })
          env.daemon.sendRawBatch(peer, null)
          env.daemon.sendRawBatch(peer, {
            events: [
              null,
              7,
              { seq: 1 },
              { session_id: session.id, seq: 3 },
              { ...good(seq), session_id: 'sess_unknown' },
              good(seq),
              good(seq + 1),
            ],
          })
          await until(() => got.length === 10, 3000, 'the good events of a malformed batch')
          assert.deepEqual(
            got.slice(8).map((e) => e.seq),
            [seq, seq + 1],
          )
          assert.equal(node.online, true)
        } finally {
          await node.close()
        }
      } finally {
        await env.stop()
      }
    })
  })
}
