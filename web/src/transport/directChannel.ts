// 回环 WebSocket：只传节点信封，握手和加密由 NodeLink 负责（spec/web.md § 15）。
import { DIRECT_PATH, DIRECT_PORTS } from '@/protocol'
import type { WebSocketLike } from './client'
import type { LinkTransport } from './nodeLink'
import { decodeEnvelope, encodeEnvelope, makeEnvelope, type Envelope } from './wire'

const OPEN_TIMEOUT_MS = 2_000
const MANUAL_OPEN_TIMEOUT_MS = 60_000
const HANDSHAKE_TIMEOUT_MS = 5_000
const WS_OPEN = 1

export function isDirectPort(port: unknown): port is number {
  return typeof port === 'number' && Number.isInteger(port) && port >= DIRECT_PORTS[0] && port <= DIRECT_PORTS[1]
}

interface DirectChannelDeps {
  wsFactory: (url: string) => WebSocketLike
  nextSeq: () => number
  open: () => void
  frame: (env: Envelope) => void
  closed: (code: number) => void
}

export class DirectChannel implements LinkTransport {
  private ws: WebSocketLike | null = null
  private timer: ReturnType<typeof setTimeout> | undefined

  constructor(
    private readonly from: string,
    private readonly to: string,
    readonly port: number,
    private readonly deps: DirectChannelDeps,
  ) {}

  connect(manual: boolean): void {
    if (!isDirectPort(this.port)) return this.reset()
    let ws: WebSocketLike
    try {
      ws = this.deps.wsFactory(`ws://127.0.0.1:${this.port}${DIRECT_PATH}`)
    } catch {
      return this.reset()
    }
    this.ws = ws
    ws.binaryType = 'arraybuffer'
    this.timer = setTimeout(() => this.reset(), manual ? MANUAL_OPEN_TIMEOUT_MS : OPEN_TIMEOUT_MS)
    ws.onopen = () => {
      clearTimeout(this.timer)
      this.timer = setTimeout(() => this.reset(), HANDSHAKE_TIMEOUT_MS)
      this.deps.open()
    }
    ws.onmessage = ({ data }) => {
      if (!(data instanceof ArrayBuffer) && !(data instanceof Uint8Array)) return
      let env: Envelope
      try {
        env = decodeEnvelope(data instanceof Uint8Array ? data : new Uint8Array(data))
      } catch {
        return
      }
      if (env.from === this.to && env.to === this.from && env.kind !== 'control') this.deps.frame(env)
    }
    ws.onerror = () => {
      // 浏览器随后发 close，关停类的关闭码由 close 统一处理。
    }
    ws.onclose = ({ code }) => {
      this.close(false)
      this.deps.closed(code)
    }
  }

  handshakeDone(): void {
    clearTimeout(this.timer)
    this.timer = undefined
  }

  canSend(): boolean {
    return this.ws?.readyState === WS_OPEN
  }

  sendHandshake(to: string, body: Uint8Array): number | null {
    return this.send(to, 'handshake', body)
  }

  sendData(to: string, body: Uint8Array): number | null {
    return this.send(to, 'data', body)
  }

  private send(to: string, kind: 'handshake' | 'data', body: Uint8Array): number | null {
    if (!this.ws || !this.canSend() || to !== this.to) return null
    const seq = this.deps.nextSeq()
    try {
      this.ws.send(encodeEnvelope(makeEnvelope(this.from, to, kind, seq, body)))
      return seq
    } catch {
      return null
    }
  }

  discardPending(): void {}
  handshakeHeld(): boolean {
    return false
  }

  reset(): void {
    this.close()
    this.deps.closed(1006)
  }

  close(sendClose = true): void {
    this.handshakeDone()
    const ws = this.ws
    this.ws = null
    if (!ws) return
    ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
    if (sendClose) {
      try {
        ws.close(1000)
      } catch {
        // 浏览器可能已关闭了这条连接。
      }
    }
  }
}
