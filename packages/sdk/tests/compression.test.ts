// RPC 压缩阈值来自最近的 node.info；无信息时用默认值，上传块始终跳过压缩。
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import {
  decodeFrame,
  decodeRpc,
  encodeFrames,
  encodeRpc,
  hexOf,
  isRequest,
  makeEnvelope,
  OpenError,
  type Crypto,
  type NodeInfo,
  type Transport,
} from '@anycon/protocol'
import { HubConnection } from '../src/hub.js'
import { NodeLink } from '../src/link.js'
import { cryptoImpls } from './harness.js'

function setup(crypto: Crypto) {
  const daemon = crypto.generateKeypair()
  const client = crypto.generateKeypair()
  const handshakes: Uint8Array[] = []
  const sent: Uint8Array[] = []
  const thresholds: Array<number | undefined> = []
  let server: Transport
  let seq = 0
  const hub = new HubConnection({
    url: 'ws://unused',
    client: { kind: 'sdk', name: 'test', platform: 'test', version: 'test' },
  })
  hub.sendEnvelope = (_to, _kind, body) => {
    handshakes.push(body)
    return ++seq
  }
  hub.sendEncoded = (_to, _kind, body) => {
    sent.push(body)
    return { seq: ++seq, frame: body }
  }
  const wrapped: Crypto = {
    ...crypto,
    reconnect(role, local, remote) {
      const hs = crypto.reconnect(role, local, remote)
      const into = hs.intoTransport.bind(hs)
      hs.intoTransport = () => {
        const transport = into()
        const seal = transport.seal.bind(transport)
        transport.seal = (plain, min) => {
          thresholds.push(min)
          return seal(plain, min)
        }
        return transport
      }
      return hs
    },
  }
  const link = new NodeLink(hub, wrapped, client, {
    id: 'daemon',
    publicKey: hexOf(daemon.public),
    pairedAtMs: 0,
  })
  const deliver = (body: Uint8Array, kind: 'data' | 'handshake' = 'data') =>
    link.onEnvelope(makeEnvelope('daemon', 'client', kind, ++seq, body))
  function finish() {
    const hs = crypto.reconnect('responder', daemon)
    hs.read(handshakes.at(-1)!)
    deliver(hs.write(), 'handshake')
    server = hs.intoTransport()
    assert.equal(link.ready, true)
  }
  link.onHubAuthed(['daemon'])
  finish()
  return {
    link,
    thresholds,
    finish,
    handshakes,
    async request(
      method: string,
      length: number,
      expected: number | undefined,
      result: unknown = {},
    ) {
      const pending = link.rpc.request(method, { text: 'a'.repeat(length) })
      assert.equal(thresholds.at(-1), expected)
      const frame = decodeFrame(sent.at(-1)!)
      assert.equal(frame.kind, 'whole')
      if (frame.kind !== 'whole') throw new Error('expected whole')
      const request = decodeRpc(server.open(frame.data))
      assert.ok(isRequest(request))
      assert.equal(request.method, method)
      const response = encodeRpc({ jsonrpc: '2.0', id: request.id, result })
      deliver(encodeFrames(server.seal(response, 256), 0)[0]!)
      assert.deepEqual(await pending, result)
    },
    invalid() {
      deliver(encodeFrames(server.encrypt(Uint8Array.of(0xff)), 0)[0]!)
    },
  }
}

const info = (compression: boolean, compress_min_bytes: number): NodeInfo => ({
  node_id: 'daemon',
  name: 'daemon',
  version: 'test',
  platform: 'test',
  protocol_version: 1,
  started_at_ms: 0,
  capabilities: { audit: false, blobs: false, fs: false, search: false, workspace: false },
  transport: { compression, compress_min_bytes },
})

for (const impl of cryptoImpls)
  describe(`RPC compression (${impl.label})`, () => {
    it('reports nonce consumption for open failures', async () => {
      const crypto = await impl.load()
      const client = crypto.generateKeypair()
      const daemon = crypto.generateKeypair()
      const initiator = crypto.reconnect('initiator', client, daemon.public)
      const responder = crypto.reconnect('responder', daemon)
      responder.read(initiator.write())
      initiator.read(responder.write())
      const a = initiator.intoTransport()
      const b = responder.intoTransport()
      try {
        const valid = a.seal(Uint8Array.of(42))
        const forged = valid.slice()
        forged[forged.length - 1]! ^= 0xff
        assert.throws(
          () => b.open(forged),
          (error: unknown) => error instanceof OpenError && !error.nonceConsumed,
        )
        assert.deepEqual(b.open(valid), Uint8Array.of(42))
        assert.throws(
          () => b.open(a.encrypt(Uint8Array.of(2))),
          (error: unknown) => error instanceof OpenError && error.nonceConsumed,
        )
      } finally {
        a.free()
        b.free()
      }
    })

    it('uses defaults, cached and fresh settings, and excludes upload chunks', async () => {
      const t = setup(await impl.load())
      try {
        await t.request('test.echo', 2000, 1024)
        await t.request('test.echo', 0, undefined)
        t.link.nodeInfo = info(true, 256)
        await t.request('test.echo', 500, 256)
        await t.request('blob.put_chunk', 2000, undefined)
        await t.request('node.info', 0, undefined, info(true, 4096))
        await t.request('test.echo', 2000, undefined)
        await t.request('test.echo', 5000, 4096)
        await t.request('node.info', 0, undefined, info(false, 256))
        await t.request('test.echo', 5000, undefined)
        t.link.onControl({ type: 'peer_online', device: 'daemon' })
        t.finish()
        await t.request('test.echo', 5000, undefined)
      } finally {
        t.link.close()
      }
    })

    it('drops a transport after open fails and completes a new handshake', async () => {
      const t = setup(await impl.load())
      try {
        const pending = t.link.rpc.request('test.echo')
        const rejected = assert.rejects(pending, /re-handshaking/)
        t.invalid()
        assert.equal(t.link.ready, false)
        assert.equal(t.handshakes.length, 2)
        await rejected
        t.finish()
        await t.request('test.echo', 0, undefined)
      } finally {
        t.link.close()
      }
    })
  })
