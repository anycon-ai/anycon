// 标准 base64（带 padding）和字节数组互转。blob.put_chunk / blob.get 的 `data` 用它（protocol.md § 5.6）。

/** 一次交给 `String.fromCharCode` 的字节数（参数个数有引擎上限，JavaScriptCore 约 64k）。 */
const STEP = 0x2000

/** `Uint8Array.prototype.toBase64`（TC39 Uint8Array base64 提案）。TS 的 lib 里还没有，自己声明用到的部分。 */
type NativeToBase64 = (this: Uint8Array, options?: { alphabet?: 'base64' | 'base64url'; omitPadding?: boolean }) => string

/** 运行时有原生编码就返回它，没有返回 null。每次调用时再查，测试可以临时装上 / 拿掉。 */
function nativeToBase64(): NativeToBase64 | null {
  const fn: unknown = (Uint8Array.prototype as unknown as Record<string, unknown>).toBase64
  return typeof fn === 'function' ? (fn as NativeToBase64) : null
}

/**
 * 字节 → 标准 base64（带 padding）。上传时每个分片都要编码一次：原生的 `toBase64` 比逐段 `String.fromCharCode` + `btoa`
 * 快两个数量级，有就用它；没有时退回后者，两者输出逐字节相同。
 */
export function bytesToBase64(bytes: Uint8Array): string {
  const native = nativeToBase64()
  if (native) return native.call(bytes)
  let bin = ''
  for (let i = 0; i < bytes.length; i += STEP) bin += String.fromCharCode(...bytes.subarray(i, i + STEP))
  return btoa(bin)
}

/** 不合法的 base64 会抛 `InvalidCharacterError`。 */
export function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

/** base64url（无 padding，`-` `_`）→ 字节。VAPID 公钥、`PushSubscription.toJSON().keys` 都是这个编码。 */
export function base64UrlToBytes(b64url: string): Uint8Array<ArrayBuffer> {
  const std = b64url.replace(/-/g, '+').replace(/_/g, '/')
  const bin = atob(std + '='.repeat((4 - (std.length % 4)) % 4))
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

/** 字节 → base64url（无 padding）。 */
export function bytesToBase64Url(bytes: Uint8Array): string {
  return bytesToBase64(bytes).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}
