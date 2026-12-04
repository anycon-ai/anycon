import { describe, expect, it } from 'vitest'
import { base64ToBytes, base64UrlToBytes, bytesToBase64, bytesToBase64Url } from './base64'

describe('base64', () => {
  it('round-trips every byte value, including lengths that need padding', () => {
    for (const len of [0, 1, 2, 3, 255, 256, 0x2000, 0x2001, 20_000]) {
      const bytes = Uint8Array.from({ length: len }, (_, i) => (i * 7 + 3) % 256)
      const b64 = bytesToBase64(bytes)
      expect(base64ToBytes(b64)).toEqual(bytes)
      expect(b64.length % 4).toBe(0)
    }
  })

  it('matches the standard alphabet and padding', () => {
    expect(bytesToBase64(new TextEncoder().encode('Man'))).toBe('TWFu')
    expect(bytesToBase64(new TextEncoder().encode('Ma'))).toBe('TWE=')
    expect(bytesToBase64(new TextEncoder().encode('M'))).toBe('TQ==')
    expect(bytesToBase64(Uint8Array.from([0xfb, 0xff]))).toBe('+/8=')
  })

  it('rejects text that is not base64', () => {
    expect(() => base64ToBytes('not base64!')).toThrow()
  })
})

describe('base64url', () => {
  it('uses - and _ instead of + and /, and drops the padding', () => {
    expect(bytesToBase64Url(Uint8Array.from([0xfb, 0xff]))).toBe('-_8')
    expect(base64UrlToBytes('-_8')).toEqual(Uint8Array.from([0xfb, 0xff]))
    expect(bytesToBase64Url(new TextEncoder().encode('M'))).toBe('TQ')
  })

  it('round-trips a 65-byte uncompressed P-256 point (a VAPID public key)', () => {
    const key = Uint8Array.from({ length: 65 }, (_, i) => (i * 37 + 4) % 256)
    key[0] = 4
    const text = bytesToBase64Url(key)
    expect(text).toMatch(/^[A-Za-z0-9_-]+$/)
    expect(base64UrlToBytes(text)).toEqual(key)
  })

  it('rejects text that is not base64url', () => {
    expect(() => base64UrlToBytes('not base64url!')).toThrow()
  })
})

describe('bytesToBase64 native and fallback paths', () => {
  type Proto = Record<string, unknown>
  const proto = Uint8Array.prototype as unknown as Proto
  const original = Object.getOwnPropertyDescriptor(proto, 'toBase64')

  /** 参照实现：Node 的 Buffer（标准字母表、带 padding）。 */
  const reference = (bytes: Uint8Array): string => Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64')

  function restore(): void {
    if (original) Object.defineProperty(proto, 'toBase64', original)
    else delete proto.toBase64
  }

  /** 强制走退路：拿掉原生方法。 */
  function withoutNative<T>(f: () => T): T {
    delete proto.toBase64
    try {
      return f()
    } finally {
      restore()
    }
  }

  /** 强制走原生路径：运行时没有就装一个（按参照实现），并记录调用次数。 */
  function withNative<T>(f: (calls: () => number) => T): T {
    let n = 0
    const impl = original?.value as ((this: Uint8Array) => string) | undefined
    Object.defineProperty(proto, 'toBase64', {
      configurable: true,
      writable: true,
      value: function (this: Uint8Array): string {
        n++
        return impl ? impl.call(this) : reference(this)
      },
    })
    try {
      return f(() => n)
    } finally {
      restore()
    }
  }

  function samples(): Uint8Array[] {
    const lengths = [0, 1, 2, 3, 4, 5, 0x1fff, 0x2000, 0x2001, 0x2002, 0x4000 + 1, 100_000]
    const out = lengths.map((len) => Uint8Array.from({ length: len }, (_, i) => (i * 131 + 17) % 256))
    for (let k = 0; k < 20; k++) {
      const bytes = new Uint8Array(Math.floor(Math.random() * 3 * 0x2000))
      crypto.getRandomValues(bytes.subarray(0, Math.min(bytes.length, 65_536)))
      out.push(bytes)
    }
    // 不从 0 开始的视图：只编码视图里的那段
    out.push(Uint8Array.from({ length: 64 }, (_, i) => i).subarray(5, 38))
    return out
  }

  it('both paths give the same standard, padded output', () => {
    for (const bytes of samples()) {
      const viaFallback = withoutNative(() => bytesToBase64(bytes))
      const viaNative = withNative((calls) => {
        const s = bytesToBase64(bytes)
        expect(calls()).toBe(1)
        return s
      })
      expect(viaFallback).toBe(reference(bytes))
      expect(viaNative).toBe(viaFallback)
    }
  })

  it('the fallback still handles the known vectors', () => {
    withoutNative(() => {
      expect(bytesToBase64(new TextEncoder().encode('Ma'))).toBe('TWE=')
      expect(bytesToBase64(Uint8Array.from([0xfb, 0xff]))).toBe('+/8=')
      expect(bytesToBase64Url(Uint8Array.from([0xfb, 0xff]))).toBe('-_8')
    })
  })
})
