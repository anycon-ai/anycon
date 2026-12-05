import { OpenError } from '@anycon/protocol'
import { describe, expect, it } from 'vitest'
import { createFakeCrypto } from './fakeCrypto'

function transports() {
  const crypto = createFakeCrypto()
  const client = crypto.generateKeypair()
  const daemon = crypto.generateKeypair()
  const initiator = crypto.reconnect('initiator', client, daemon.public)
  const responder = crypto.reconnect('responder', daemon)
  responder.read(initiator.write())
  initiator.read(responder.write())
  return [initiator.intoTransport(), responder.intoTransport()] as const
}

describe('假传输的 seal / open', () => {
  it('在密文内部携带未压缩标记，并支持双向往返和空消息体', () => {
    const [a, b] = transports()
    const plaintext = Uint8Array.from(new TextEncoder().encode('消息内容'))
    expect(b.decrypt(a.seal(plaintext, 0))).toEqual(Uint8Array.of(0, ...plaintext))
    expect(b.open(a.seal(plaintext))).toEqual(plaintext)
    expect(a.open(b.seal(plaintext, 0))).toEqual(plaintext)
    expect(b.open(a.seal(new Uint8Array(0)))).toEqual(new Uint8Array(0))
  })

  it('区分解密失败与已消耗 nonce 的内部格式错误', () => {
    const [a, b] = transports()
    const valid = a.seal(Uint8Array.of(42))
    const forged = valid.slice()
    forged[forged.length - 1]! ^= 0xff
    expect(() => b.open(forged)).toThrow(expect.objectContaining({ nonceConsumed: false }))
    expect(b.open(valid)).toEqual(Uint8Array.of(42))
    expect(() => b.open(a.encrypt(Uint8Array.of(2)))).toThrow(new OpenError('malformed sealed message', true))
    expect(() => b.open(a.encrypt(new Uint8Array(0)))).toThrow(expect.objectContaining({ nonceConsumed: true }))
  })

  it('拒绝缺少标记和未知标记，解密成功后 nonce 已推进', () => {
    const [a, b] = transports()
    expect(() => b.open(a.encrypt(new Uint8Array(0)))).toThrow('malformed sealed message')
    expect(() => b.open(a.encrypt(Uint8Array.of(2)))).toThrow('malformed sealed message')
    const plaintext = Uint8Array.of(42)
    expect(b.open(a.seal(plaintext))).toEqual(plaintext)
  })
})
