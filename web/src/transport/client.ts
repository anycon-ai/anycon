// 传输层的总管：hub WebSocket、认证、配对，以及每个节点的直连和 Noise 会话。
// 对 UI 层只暴露 `ClientSink`（状态变化回调）和 `request(nodeId, method, params)`。
import { OpenError } from '@anycon/protocol'
import type { AuthFailReason, ClientInfo, Control, DropReason, EnrollMethod, NodeDirectCloseParams, NodeDirectOpenResult, NodeInfo, NotifyBody, PairAck, PairFailReason } from '@/protocol'
import { APP_VERSION, CLOSE_CODE, IDLE_PROBE_MS, METHODS, PAIR_ACK_TIMEOUT_MS, PAIR_STEP_TIMEOUT_MS, PROBE_TIMEOUT_MS, PROTOCOL_VERSION, ROTATE_QUICK_SENDS, ROTATE_RECHECK_MS, ROTATE_RETRY_MS, TOKEN_MAX_AGE_MS, VISIBLE_PROBE_IDLE_MS } from '@/lib/constants'
import { bytesEqual } from '@/lib/bytes'
import { isValidPairCode } from '@/lib/code'
import { isRecord } from '@/lib/guards'
import { defaultDeviceName } from '@/lib/device'
import { mark, shortId } from '@/lib/timing'
import { forgetNodePrefs } from '@/stores/prefs'
import { forgetAnswered } from '@/features/inbox/today'
import * as db from '@/db'
import {
  hubReduce,
  initialHub,
  STABLE_AFTER_MS,
  nodeConnState,
  type HubEvent,
  type HubHalt,
  type HubMachine,
  type HubPhase,
  type NodeConnState,
} from './connection'
import type { FullCrypto, Handshake, Keypair, Transport } from './crypto'
import { DirectChannel, isDirectPort } from './directChannel'
import { EnrollError, EnrollRun, runInitiator, type EnrollHooks, type EnrollParams } from './enroll'
import { inlineKdf, type Kdf } from './kdf'
import type { PairDoneEvent, PairEvent } from './events'
import { Mailbox, MailboxClosed, MailboxTimeout } from './mailbox'
import { NodeLink, type LinkTransport } from './nodeLink'
import { decodeNotifyBody } from './notifyBody'
import { nextPaint } from './paint'
import { RpcCallError } from './rpcClient'
import { EnvelopeSender } from './sender'
import { tokenRotationDue } from './tokenRotation'
import { decodeControl, decodeEnvelope, decodeFrame, decodeRpc, encodeControl, encodeEnvelope, isRpcNotification, makeEnvelope, Reassembler, type Envelope } from './wire'

// ---- 对外类型 ----

export interface WebSocketLike {
  binaryType: string
  readonly readyState: number
  onopen: ((ev: unknown) => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onclose: ((ev: { code: number; reason?: string }) => void) | null
  onerror: ((ev: unknown) => void) | null
  send(data: Uint8Array): void
  close(code?: number, reason?: string): void
}

export interface ClientStorage {
  loadIdentity(): Promise<db.IdentityRecord | undefined>
  saveIdentity(rec: db.IdentityRecord): Promise<void>
  /** 清掉存着的 device token（连同设备 id 和签发时间），仅当它还是 `expected`；返回是否清了（见 `db.clearDeviceToken`）。 */
  clearDeviceToken(expected: string): Promise<boolean>
  loadNodes(): Promise<db.NodeRecord[]>
  saveNode(rec: db.NodeRecord): Promise<void>
  deleteNode(nodeId: string): Promise<void>
  loadDirect(): Promise<db.DirectRecord[]>
  loadDirectMarker(nodeId: string): Promise<db.DirectRecord | undefined>
  saveDirect(rec: db.DirectRecord): Promise<void>
  updateDirectPort(nodeId: string, port: number): Promise<db.DirectRecord | undefined>
  deleteDirect(nodeId: string): Promise<void>
  wipe(): Promise<void>
}

export const idbStorage: ClientStorage = {
  loadIdentity: db.getIdentity,
  saveIdentity: db.putIdentity,
  clearDeviceToken: db.clearDeviceToken,
  loadNodes: db.listNodes,
  saveNode: db.putNode,
  deleteNode: db.deleteNode,
  loadDirect: db.listDirect,
  loadDirectMarker: db.getDirect,
  saveDirect: db.putDirect,
  updateDirectPort: db.updateDirectPort,
  deleteDirect: db.deleteDirect,
  // 换账号：本地库和 localStorage 里按节点记的东西（偏好、当天答复过的请求数）一起清
  wipe: async () => {
    forgetNodePrefs()
    forgetAnswered()
    await db.wipeAll()
  },
}

export interface HubSnapshot {
  phase: HubPhase
  /** 当前没有节点需要 hub。 */
  idle?: boolean
  /** 页面在后台，连接是我们主动断开的（spec/web.md § 7），不是断线。 */
  suspended?: boolean
  halt: HubHalt
  attempt: number
  retryInMs: number | null
  deviceId: string | null
  /** 当前身份是否已经配对过（持有正式 device token）。 */
  paired: boolean
  deviceName: string
}

export type DirectStatus = 'connecting' | 'retrying' | 'superseded'

export interface NodeSnapshot {
  nodeId: string
  conn: NodeConnState
  direct: boolean
  directEnabled: boolean
  directStatus?: DirectStatus
}

export type PairStage = 'connecting' | 'deriving' | 'matching' | 'handshaking' | 'confirming' | 'verifying' | 'done'
export type PairErrorCode =
  | 'hub_unavailable'
  | 'invalid_code'
  | PairFailReason
  | 'handshake_failed'
  | 'no_identity'
  | 'cancelled'
  | 'timeout'
  /** `pair.ack` 与 `pair_done` / 握手得到的公钥对不上（hub 或对端在撒谎）。 */
  | 'ack_invalid'
  /** 本机已有同 id 的节点，但公钥不同：绝不静默覆盖。 */
  | 'key_changed'

/** 配对握手消息 2 里 daemon 带来的自我介绍。 */
export interface NodeHello {
  name?: string
  version?: string
}

export function parseNodeHello(payload: Uint8Array): NodeHello {
  if (payload.length === 0) return {}
  try {
    const o: unknown = JSON.parse(new TextDecoder().decode(payload))
    if (!isRecord(o)) return {}
    return { name: cleanName(o.name) || undefined, version: typeof o.version === 'string' ? o.version.slice(0, 40) : undefined }
  } catch {
    return {}
  }
}

/** 节点名来自对端，只做展示：去掉控制字符、截断。 */
export function cleanName(v: unknown): string {
  if (typeof v !== 'string') return ''
  return [...v]
    .filter((c) => {
      const n = c.codePointAt(0) ?? 0
      return n >= 0x20 && n !== 0x7f && !(n >= 0x80 && n <= 0x9f)
    })
    .join('')
    .trim()
    .slice(0, 120)
}

/** 解出 `pair.ack` 通知的参数；不是 `pair.ack` 或字段不全返回 null。 */
export function parsePairAck(plain: Uint8Array): PairAck | null {
  let msg: ReturnType<typeof decodeRpc>
  try {
    msg = decodeRpc(plain)
  } catch {
    return null
  }
  if (!isRpcNotification(msg) || msg.method !== METHODS.PAIR_ACK) return null
  const p = msg.params
  if (!isRecord(p)) return null
  const { node_id, peer_id, name, version, fingerprint } = p
  if (typeof node_id !== 'string' || typeof peer_id !== 'string' || typeof name !== 'string' || typeof version !== 'string' || typeof fingerprint !== 'string') return null
  return { node_id, peer_id, name, version, fingerprint }
}

const encodeJson = (v: unknown): Uint8Array => new TextEncoder().encode(JSON.stringify(v))

export class PairError extends Error {
  constructor(
    readonly code: PairErrorCode,
    message?: string,
  ) {
    super(message ?? code)
    this.name = 'PairError'
  }
}

export interface PairResult {
  nodeId: string
  publicKey: Uint8Array
}

/** `AnyconClient.enroll` 的参数。 */
export interface EnrollRequest {
  /** daemon 的正式设备 id（账号设备列表里的 `id`）。 */
  node: string
  method: EnrollMethod
  /** 仅 `code`：`true` = 请求已配对设备批准；`false`（缺省）= 用已有的接入码。 */
  approval?: boolean
  /** 本设备的名字：作为 hint 发给 daemon（让批准的人认得出来），也是 XXpsk3 第 3 条里 `ClientInfo` 的名字。 */
  deviceName: string
  /** 仅 `password`。 */
  password?: string
}

export interface ClientSink {
  /** 当前缓存的节点信息，发送时读取。 */
  nodeInfo?(nodeId: string): NodeInfo | undefined
  hub(s: HubSnapshot): void
  node(s: NodeSnapshot): void
  /** 与该节点的 Noise 握手完成，可以开始同步。 */
  nodeReady(nodeId: string): void
  notification(nodeId: string, method: string, params: unknown): void
  /** 已配对节点发来的明文 `notify` 信封（类别 + 会话 id，没有正文）。 */
  notify?(nodeId: string, body: NotifyBody): void
  directDisabled?(): void
  /** 启动时从存储读出了已配对节点：在任何连接事件之前先让 UI 层建好节点条目。 */
  nodesLoaded?(nodes: db.NodeRecord[]): void
  /** 配对成功登记了新节点（在它的连接事件之前同步调用）。 */
  nodeAdded?(node: db.NodeRecord): void
  quota?(quota: Extract<Control, { type: 'auth_ok' }>['quota']): void
  /** hub 丢弃了一个我们发的 `data` 信封（见 `AnyconClient.onDropped`）。`nodeId` 是那封信的目标节点，查不到时为 null。 */
  dropped?(reason: DropReason, nodeId: string | null): void
}

export interface ClientDeps {
  crypto: () => Promise<FullCrypto>
  wsFactory: (url: string) => WebSocketLike
  /** 返回 hub 的 WebSocket URL（相对当前 origin）。 */
  wsUrl: () => string
  storage: ClientStorage
  rng?: () => number
  origin?: () => string
  /** 派生配对密钥（Argon2id，约 0.1–1 s）之前调用，让 UI 先画出「正在派生密钥…」。默认等下一帧。 */
  yieldToPaint?: () => Promise<void>
  /**
   * 两处 Argon2id（配对短码、节点口令）用什么算。默认在页面的 crypto 上同步算；浏览器里换成一次性 Worker（`./kdf.ts`），
   * 页面自己的 wasm 实例就不会被撑大 64 MiB。
   */
  kdf?: (crypto: FullCrypto) => Kdf
  /** 页面现在是不是在前台。默认读 `document.visibilityState`；探测只在页面看得见时发。 */
  visible?: () => boolean
}

const WS_OPEN = 1
const DIRECT_RETRY_MS = [5_000, 15_000, 45_000]
const DIRECT_ROTATION_WINDOW_MS = 15_000

interface DirectSession {
  channel: DirectChannel
  link: NodeLink
  active: boolean
  settle: (ok: boolean) => void
}

interface DirectRound {
  /** 直连刚断开，等本轮第一次尝试失败后才需要 hub。 */
  recovering: boolean
  pending?: { timer: ReturnType<typeof setTimeout>; index: number }
}

interface DirectAttempt {
  wake?: () => void
}

interface DirectRoute {
  marker?: db.DirectRecord
  cachedPort?: number
  session?: DirectSession
  round?: DirectRound
  /** 从等待中继 IK 到直连尝试结束，保留这台节点的下一个握手位置。 */
  attempt?: DirectAttempt
  relayPending?: boolean
  revoked?: boolean
  /** 首次尝试还没结束，暂时不发 hub 握手。 */
  starting: boolean
  superseded: boolean
  changing?: 'enable' | 'browser' | 'node'
  disabledByNode: number
}

export class DirectConnectError extends Error {
  constructor() {
    super('local direct connection failed')
    this.name = 'DirectConnectError'
  }
}

const noopSink: ClientSink = { hub() {}, node() {}, nodeReady() {}, notification() {} }

export class AnyconClient {
  private sink: ClientSink = noopSink
  private crypto: FullCrypto | null = null
  private identity: db.IdentityRecord | null = null
  private keypair: Keypair | null = null
  private hubMachine: HubMachine = initialHub
  private ws: WebSocketLike | null = null
  private wsAuthName = ''
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null
  private authTimer: ReturnType<typeof setTimeout> | null = null
  private stableTimer: ReturnType<typeof setTimeout> | null = null
  /** 下一次「该不该轮换 device token」的检查（`checkRotation`）；断开 / 停止时清掉。 */
  private rotateTimer: ReturnType<typeof setTimeout> | null = null
  /** 这条连接上已经发了几次 `rotate_token`（新连接清零）。 */
  private rotateSends = 0
  /** 这条连接认证用的 device token；`null` = 临时连接。hub 说它 `invalid` 时要知道到底是哪一份被拒了。 */
  private authToken: string | null = null
  private deviceId: string | null = null
  private seq = 0
  private started = false
  private loadedNodes: db.NodeRecord[] = []
  private pairPeer: string | null = null
  /** `pair_done` 里的对端正式 id：配对完成后到 `pair.ack` 到达之前，来自它的 `data` 信封进配对邮箱而不是节点链路。 */
  private pairDonePeer: string | null = null
  /** 每台节点的 hub 链路，直连就绪时搁置。 */
  private readonly links = new Map<string, NodeLink>()
  private readonly direct = new Map<string, DirectRoute>()
  private parkedRotationTimer: ReturnType<typeof setTimeout> | undefined
  private rotationWindow: ReturnType<typeof setTimeout> | undefined
  private nextParkedRotationAt = 0
  /** hub 报告的在线对端（含还没登记成节点的，比如刚配完对、PeerOnline 比登记早到）。 */
  private readonly onlinePeers = new Set<string>()
  private pairMailbox: Mailbox<PairEvent> | null = null
  private pairing = false
  /** 进行中的账号内接入（同一时刻最多一个，和 `pairing` 互斥）。 */
  private enrollRun: EnrollRun | null = null
  /** 我们已经取消的接入会话 id：hub 对已结束的会话再收到 `enroll_cancel` 会回 `enroll_failed { not_found }`，别把它当成下一次接入的失败。 */
  private readonly staleEnrollIds: string[] = []
  private lastFrameAt = 0
  /** 收到的帧数：探测用它判断「等回音期间有没有帧」（毫秒时间戳分不出同一毫秒里的两件事）。 */
  private frameCount = 0
  /** 前台探测的定时器（`IDLE_PROBE_MS` 之内没有帧就探一次）；停止 / 断开 / 后台挂起时清掉。 */
  private probeTimer: ReturnType<typeof setTimeout> | null = null
  /** 探测在途：同一时刻只探一个（`online` 可能连着来，探测定时器也可能刚好到点）。 */
  private probing = false
  /** 这条连接的 hub 在 `auth_ok` 里声明了会回应 `ping`（新连接清零）；旧 hub 会丢掉它不认识的控制消息，没声明就不探测。 */
  private hubPing = false
  /** 探测用的 `ping` id（单调递增）。 */
  private pingId = 0
  /** 在途的 `ping`：收到同 id 的 `pong`、或连接关闭时结算。 */
  private pendingPing: { id: number; settle: (got: boolean) => void } | null = null
  /** 页面在后台满 30 秒、主动断开了 hub 连接（`suspendForBackground`）：不重连，直到回到前台（`onVisible`）或用户操作。 */
  private suspended = false
  /** 出站信封：重发缓冲、`backpressure` 暂停 + 升序重发、`rate_limited` 暂停（见 sender.ts）。 */
  private readonly sender: EnvelopeSender

  constructor(private readonly deps: ClientDeps) {
    this.sender = new EnvelopeSender({
      write: (bytes) => {
        if (!this.ws || this.ws.readyState !== WS_OPEN) return false
        try {
          this.ws.send(bytes)
          return true
        } catch {
          return false
        }
      },
      // 被退回的信封已经不在缓冲里 / 对端长期收不下：这条传输的 nonce 序列断了，丢掉重新握手
      resetPeer: (to, reason) => this.relayLink(to)?.resetTransport(reason),
      // 握手信封被退回、延后到点：同一条握手消息再发一次（不重置、不新起握手）
      retryHandshake: (to) => this.relayLink(to)?.resendHandshake(),
      rng: () => (this.deps.rng ?? Math.random)(),
    })
  }

  setSink(sink: ClientSink): void {
    this.sink = sink
  }

  // ---- 生命周期 ----

  /**
   * 载入本机身份和已配对节点，按节点启动直连或中继。`accountId` 与上次不同则先清空本地库（换账号登录）。
   */
  async start(accountId: string): Promise<{ nodes: db.NodeRecord[] }> {
    if (this.started) return { nodes: this.loadedNodes }
    this.started = true
    this.suspended = false
    mark('transport.start')
    this.crypto = await this.deps.crypto()
    mark('transport.crypto_ready')
    let id = await this.deps.storage.loadIdentity()
    if (id && id.account_id && id.account_id !== accountId) {
      await this.deps.storage.wipe()
      id = undefined
    }
    if (!id) {
      const kp = this.crypto.generateKeypair()
      id = { id: 'self', static_keypair: { public: kp.public, secret: kp.secret }, device_name: defaultDeviceName(), account_id: accountId }
      await this.deps.storage.saveIdentity(id)
    } else if (!id.account_id) {
      id = { ...id, account_id: accountId }
      await this.deps.storage.saveIdentity(id)
    }
    this.identity = id
    this.keypair = { public: id.static_keypair.public, secret: id.static_keypair.secret }
    this.deviceId = id.device_id ?? null
    const [nodes, direct] = await Promise.all([this.deps.storage.loadNodes(), this.deps.storage.loadDirect()])
    mark('transport.storage_loaded')
    this.loadedNodes = nodes
    this.sink.nodesLoaded?.(nodes)
    const markers = new Map(direct.map((d) => [d.node_id, d]))
    for (const n of nodes) this.attachNode(n, markers.get(n.node_id))
    for (const n of nodes) {
      const route = this.direct.get(n.node_id)
      if (!route?.starting || !route.marker) continue
      this.startDirectRound(n.node_id)
    }
    this.updateHubDemand()
    return { nodes }
  }

  stop(): void {
    this.started = false
    this.suspended = false
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
    if (this.authTimer) clearTimeout(this.authTimer)
    if (this.stableTimer) clearTimeout(this.stableTimer)
    this.reconnectTimer = this.authTimer = this.stableTimer = null
    this.clearRotateTimer()
    this.clearParkedRotationTimer()
    clearTimeout(this.rotationWindow)
    this.rotationWindow = undefined
    this.nextParkedRotationAt = 0
    this.clearProbeTimer()
    const ws = this.ws
    this.ws = null
    if (ws) {
      ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
      try {
        ws.close(1000, 'client stop')
      } catch {
        /* ignore */
      }
    }
    for (const route of this.direct.values()) this.stopDirect(route)
    this.direct.clear()
    for (const l of this.links.values()) l.dispose()
    this.links.clear()
    this.sender.clear()
    this.hubMachine = initialHub
    this.crypto = null
    this.identity = null
    this.deviceId = null
    this.onlinePeers.clear()
    this.keypair = null
    this.loadedNodes = []
  }

  get snapshot(): HubSnapshot {
    return {
      phase: this.hubMachine.phase,
      idle: !this.needsHub(),
      suspended: this.suspended,
      halt: this.hubMachine.halt ?? (this.hasDisplacedNode() ? 'superseded' : null),
      attempt: this.hubMachine.attempt,
      retryInMs: this.hubMachine.retryInMs,
      deviceId: this.deviceId,
      paired: !!this.identity?.device_token,
      deviceName: this.identity?.device_name ?? '',
    }
  }

  get deviceName(): string {
    return this.identity?.device_name ?? defaultDeviceName()
  }

  private publishHub(): void {
    this.sink.hub(this.snapshot)
  }

  private publishNode(nodeId: string): void {
    if (!this.links.has(nodeId)) return
    const route = this.direct.get(nodeId)
    const active = route?.session?.active ?? false
    let directStatus: DirectStatus | undefined
    if (route?.superseded) directStatus = 'superseded'
    else if (route?.starting) directStatus = 'connecting'
    else if (route?.attempt && !active) directStatus = 'retrying'
    this.sink.node({ nodeId, conn: this.nodeConn(nodeId), direct: active, directEnabled: !!this.directMarker(nodeId), directStatus })
  }

  // ---- 节点管理 ----

  private nodeLink(rec: Pick<db.NodeRecord, 'node_id' | 'public_key'>, transport: LinkTransport, onChange: () => void, onReady: () => void): NodeLink {
    return new NodeLink(rec.node_id, rec.public_key, {
      nodeInfo: (id) => this.sink.nodeInfo?.(id),
      crypto: this.crypto!,
      keypair: this.keypair!,
      transport,
      onChange,
      onReady: () => {
        mark(`node.ready ${shortId(rec.node_id)}`)
        onReady()
      },
      onNotification: (id, method, params) => this.sink.notification(id, method, params),
    })
  }

  private attachNode(rec: db.NodeRecord, marker?: db.DirectRecord): NodeLink {
    const nodeId = rec.node_id
    const existing = this.links.get(nodeId)
    if (existing) {
      const route = this.direct.get(nodeId)
      if (route) {
        this.stopDirect(route)
        route.superseded = false
        route.revoked = false
        route.relayPending = false
      }
      existing.rekey(rec.public_key)
      if (!existing.machine.peerOnline && this.onlinePeers.has(nodeId) && this.canLinkSend(nodeId)) existing.peerOnline()
      this.publishNode(nodeId)
      return existing
    }
    const cachedPort = rec.info?.direct?.port
    const route: DirectRoute = {
      marker,
      cachedPort: isDirectPort(cachedPort) ? cachedPort : undefined,
      starting: !!this.deviceId && !!this.identity?.device_token && !!marker && !marker.disabled,
      superseded: false,
      disabledByNode: 0,
    }
    const link = this.nodeLink(rec, {
      canSend: () => this.canLinkSend(nodeId),
      canHandshake: () => !route.attempt,
      sendData: (to, bytes) => this.sendEnvelope(to, 'data', bytes),
      sendHandshake: (to, bytes) => this.sendEnvelope(to, 'handshake', bytes),
      discardPending: (id) => this.sender.discardPeer(id),
      handshakeHeld: (id) => this.sender.isHandshakeHeld(id),
    }, () => {
      if (link.machine.noise !== 'handshaking') route.attempt?.wake?.()
      this.publishNode(nodeId)
    }, () => {
      this.sender.handshakeDone(nodeId)
      this.publishNode(nodeId)
      this.sink.nodeReady(nodeId)
    })
    this.links.set(nodeId, link)
    this.direct.set(nodeId, route)
    this.publishNode(nodeId)
    if (this.onlinePeers.has(nodeId) && this.canLinkSend(nodeId)) {
      link.peerOnline()
    }
    return link
  }

  private relayLink(nodeId: string): NodeLink | undefined {
    const route = this.direct.get(nodeId)
    if (route?.starting || route?.superseded || route?.revoked || route?.session?.active) return undefined
    return this.links.get(nodeId)
  }

  private activeLink(nodeId: string): NodeLink | undefined {
    const route = this.direct.get(nodeId)
    if (route?.session?.active) return route.session.link
    return this.relayLink(nodeId)
  }

  /**
   * 节点链路（IK 握手和 Noise 传输）能不能往这个节点发。除了 hub 可写，还要求：
   * - 连接是正式设备的：吊销后 token 已清掉，重新配对走临时连接，hub 不会把它的信封转发给任何已配对节点；
   * - 不是正在跟这个节点做配对握手：撮合之后 hub 放行临时连接发给 host 的所有 `handshake` 帧，daemon 把它们都当配对握手读，
   *   旧链路的 IK 混进来会让这次配对解密失败、被作废。`pair_done` 之后 daemon 就在等 IK 了，不受这条限制。
   */
  private canLinkSend(nodeId: string): boolean {
    if (!this.canSend() || !this.identity?.device_token || !this.relayLink(nodeId)) return false
    return !(this.pairing && this.pairDonePeer === null && this.pairPeer === nodeId)
  }

  knownNodeIds(): string[] {
    return [...this.links.keys()]
  }

  nodeConn(nodeId: string): NodeConnState {
    const route = this.direct.get(nodeId)
    if (route?.session?.active) return 'ready'
    if (route?.revoked) return 'noise_failed'
    if (route?.starting || route?.round?.recovering) return 'noise_handshaking'
    if (route?.superseded) return 'peer_offline'
    const link = this.links.get(nodeId)
    return link ? nodeConnState(this.hubMachine.phase, link.machine) : this.hubMachine.phase
  }

  isReady(nodeId: string): boolean {
    return this.activeLink(nodeId)?.ready ?? false
  }

  /** 把节点登记进来（配对完成后）。 */
  async addNode(rec: db.NodeRecord): Promise<void> {
    await this.deps.storage.saveNode(rec)
    this.attachNode(rec)
    this.updateHubDemand()
  }

  async removeNode(nodeId: string): Promise<void> {
    const route = this.direct.get(nodeId)
    if (route) this.stopDirect(route)
    this.direct.delete(nodeId)
    this.links.get(nodeId)?.dispose()
    this.links.delete(nodeId)
    this.updateHubDemand()
    await this.deps.storage.deleteNode(nodeId)
  }

  /**
   * 链路没就绪、请求发不出去：带上这一刻的连接状态，界面才说得清是连不上 hub 还是节点离线（`lib/errors.ts`）。
   * 状态还是 `ready` 却发不出去，是连接正在关、状态还没更新：当作还在连接，不怪节点。
   */
  private offlineError(nodeId: string, method: string): RpcCallError {
    const conn = this.nodeConn(nodeId)
    return new RpcCallError('offline', `${method}: node link not ready`, undefined, undefined, conn === 'ready' ? 'noise_handshaking' : conn)
  }

  async request<R = unknown>(nodeId: string, method: string, params: unknown = {}, timeoutMs?: number): Promise<R> {
    const link = this.activeLink(nodeId)
    if (!link) {
      if (!this.links.has(nodeId)) throw new Error(`unknown node ${nodeId}`)
      throw this.offlineError(nodeId, method)
    }
    const result = await link.request<R>(method, params, timeoutMs).catch((e: unknown) => {
      throw e instanceof RpcCallError && e.kind === 'offline' ? this.offlineError(nodeId, method) : e
    })
    if (method === 'node.info' && this.activeLink(nodeId) === link) this.reconcileDirectInfo(nodeId, result as NodeInfo)
    return result
  }

  // ---- 本地直连 ----

  private directMarker(nodeId: string): db.DirectRecord | undefined {
    const marker = this.direct.get(nodeId)?.marker
    return marker?.disabled ? undefined : marker
  }

  async enableDirect(nodeId: string): Promise<void> {
    const route = this.direct.get(nodeId)
    if (!route || route.changing || route.session || this.directMarker(nodeId)) throw new DirectConnectError()
    route.changing = 'enable'
    try {
      const { port, expires_at_ms } = await this.request<NodeDirectOpenResult>(nodeId, METHODS.NODE_DIRECT_OPEN)
      if (this.direct.get(nodeId) !== route) throw new DirectConnectError()
      if (!await this.attemptDirect(nodeId, route, { port })) {
        if (expires_at_ms != null && this.direct.get(nodeId) === route) {
          const params: NodeDirectCloseParams = { trial_only: true }
          await this.request(nodeId, METHODS.NODE_DIRECT_CLOSE, params).catch((e: unknown) => {
            console.warn('anycon: could not close the local direct trial', e)
          })
        }
        throw new DirectConnectError()
      }
      const current = this.direct.get(nodeId)
      const session = current?.session
      if (current !== route || !session?.active) throw new DirectConnectError()
      const previous = route.marker
      const marker = { node_id: nodeId, port, enabled_at_ms: Date.now() }
      route.marker = marker
      route.cachedPort = undefined
      try {
        await this.deps.storage.saveDirect(marker)
      } catch (e) {
        if (route.marker === marker && this.direct.get(nodeId) === route) {
          route.marker = previous
          this.fallBackToHub(nodeId, route)
        }
        throw e
      }
      if (this.direct.get(nodeId)?.session !== session) throw new DirectConnectError()
      this.publishNode(nodeId)
    } finally {
      route.changing = undefined
    }
  }

  async disableDirect(nodeId: string, scope: 'browser' | 'node'): Promise<void> {
    const route = this.direct.get(nodeId)
    if (!route || route.changing) return
    route.changing = scope
    const hadRetry = !!route.round
    if (hadRetry) this.stopDirect(route)
    try {
      if (scope === 'browser') {
        const previous = route.marker
        if (!previous) return
        const marker = { ...previous, disabled: true }
        route.marker = marker
        try {
          await this.deps.storage.saveDirect(marker)
        } catch (e) {
          if (route.marker === marker) route.marker = previous
          throw e
        }
      } else {
        const disabledByNode = route.disabledByNode
        try {
          await this.request(nodeId, METHODS.NODE_DIRECT_CLOSE)
        } catch (e) {
          // daemon 可以先用 4010 关 socket，再回 RPC。
          if (route.disabledByNode === disabledByNode) throw e
        }
        if (this.direct.get(nodeId) !== route) return
        route.marker = undefined
        await this.deps.storage.deleteDirect(nodeId).finally(() => {
          if (this.direct.get(nodeId) === route) this.fallBackToHub(nodeId, route)
        })
        return
      }
      if (this.direct.get(nodeId) === route) this.fallBackToHub(nodeId, route)
    } finally {
      route.changing = undefined
      if (hadRetry && this.direct.get(nodeId) === route && !this.startDirectRound(nodeId)) {
        this.updateHubDemand()
        this.resumeRelay(nodeId, route)
        this.publishNode(nodeId)
      }
    }
  }

  private reconcileDirectInfo(nodeId: string, info: NodeInfo): void {
    const route = this.direct.get(nodeId)
    if (!route?.marker || route.changing || !this.identity?.device_token) return
    if (isDirectPort(info.direct?.port)) route.cachedPort = undefined
    if (!info.direct && !route.session?.active) {
      route.marker = undefined
      this.fallBackToHub(nodeId, route)
      void this.deps.storage.deleteDirect(nodeId).catch(this.logDirectStorageError)
    } else if (isDirectPort(info.direct?.port) && info.direct.port !== route.marker.port) {
      const previous = route.marker
      void this.deps.storage.updateDirectPort(nodeId, info.direct.port).then((marker) => {
        if (this.direct.get(nodeId) !== route || route.changing || route.marker !== previous) return
        route.marker = marker
        if (!this.startDirectRound(nodeId)) this.publishNode(nodeId)
      }).catch(this.logDirectStorageError)
    }
  }

  private logDirectStorageError(e: unknown): void {
    console.warn('anycon: could not access the local direct setting', e)
  }

  private directHalted(): boolean {
    const halt = this.hubMachine.halt
    return halt === 'revoked' || halt === 'invalid_token' || halt === 'suspended'
  }

  /** 用户点重试时，把这一轮的下一次尝试提前。没有进行中的一轮时才开始新一轮。 */
  retryDirect(nodeId: string): boolean {
    const route = this.direct.get(nodeId)
    const round = route?.round
    if (route && round?.pending) {
      void this.runDirectRound(nodeId, route, round, round.pending.index)
      return true
    }
    return this.startDirectRound(nodeId)
  }

  /** 立即试一次，失败后分别等 5、15、45 秒。自动触发保留进行中的一轮。 */
  private startDirectRound(nodeId: string, recovering = false): boolean {
    const route = this.direct.get(nodeId)
    if (!route || route.round || route.attempt || route.session || route.superseded || route.revoked || route.changing ||
      !this.deviceId || !this.identity?.device_token || this.directHalted() || !this.directMarker(nodeId)) return false
    const round: DirectRound = { recovering }
    route.round = round
    void this.runDirectRound(nodeId, route, round, 0)
    return true
  }

  private async runDirectRound(nodeId: string, route: DirectRoute, round: DirectRound, index: number): Promise<void> {
    clearTimeout(round.pending?.timer)
    round.pending = undefined
    const connected = await this.attemptDirect(nodeId, route)
    if (route.round !== round) return
    const delay = DIRECT_RETRY_MS[index]
    if (!connected && delay !== undefined && this.directMarker(nodeId) && !this.directHalted()) {
      const timer = setTimeout(() => void this.runDirectRound(nodeId, route, round, index + 1), delay)
      round.pending = { timer, index: index + 1 }
    } else {
      route.round = undefined
    }
  }

  private async attemptDirect(nodeId: string, route: DirectRoute, trial?: { port: number }): Promise<boolean> {
    const relay = this.links.get(nodeId)
    if (!relay || !this.deviceId || !this.identity?.device_token || this.directHalted() || route.attempt || route.session) return false
    const attempt: DirectAttempt = {}
    route.attempt = attempt
    this.publishNode(nodeId)
    try {
      // 等中继当前的 IK 完成，期间仍允许它收回复或重发同一条握手信封。
      if (relay.machine.noise === 'handshaking') {
        await new Promise<void>((resolve) => { attempt.wake = resolve })
      }
      if (route.attempt !== attempt) return false
      if (trial) return await this.openDirect(nodeId, route, trial.port, true)

      const previous = route.marker
      const marker = await this.deps.storage.loadDirectMarker(nodeId)
      if (route.attempt !== attempt) return false
      route.marker = marker
      // 启动时优先用缓存的 node.info；其他标签页改过端口时，采用新读到的标记。
      const cachedPort = route.starting && marker?.port === previous?.port ? route.cachedPort : undefined
      route.cachedPort = undefined
      if (!marker || marker.disabled) return false
      return await this.openDirect(nodeId, route, cachedPort ?? marker.port, false)
    } catch (e) {
      this.logDirectStorageError(e)
      route.cachedPort = undefined
      return false
    } finally {
      if (route.attempt === attempt) {
        route.attempt = undefined
        route.starting = false
        if (route.round) route.round.recovering = false
        this.updateHubDemand()
        this.resumeRelay(nodeId, route)
        this.publishNode(nodeId)
      }
    }
  }

  private relayPeerOnline(nodeId: string): void {
    const route = this.direct.get(nodeId)
    if (route?.attempt) {
      route.relayPending = true
      return
    }
    if (route) route.relayPending = false
    this.relayLink(nodeId)?.peerOnline()
  }

  private resumeRelay(nodeId: string, route: DirectRoute): void {
    const relay = this.relayLink(nodeId)
    if (!relay || route.attempt || !this.onlinePeers.has(nodeId) || !this.canLinkSend(nodeId)) return
    if (route.relayPending || !relay.machine.peerOnline) {
      route.relayPending = false
      relay.peerOnline()
    } else if (relay.machine.noise === 'none') {
      relay.startHandshake()
    }
  }

  private openDirect(nodeId: string, route: DirectRoute, port: number, manual: boolean): Promise<boolean> {
    const relay = this.links.get(nodeId)
    const deviceId = this.deviceId
    if (!deviceId || !this.identity?.device_token || !relay || route.session) return Promise.resolve(false)
    return new Promise((settle) => {
      const channel = new DirectChannel(deviceId, nodeId, port, {
        wsFactory: this.deps.wsFactory,
        nextSeq: () => ++this.seq,
        open: () => link.peerOnline(),
        frame: (env) => {
          if (env.kind === 'handshake') link.onHandshake(env.body)
          else if (session.active && env.kind === 'data') link.onData(env.body)
          else if (session.active && env.kind === 'notify') this.onNotify(env)
        },
        closed: (code) => this.onDirectClosed(nodeId, route, session, code),
      })
      const link = this.nodeLink({ node_id: nodeId, public_key: relay.publicKey }, channel, () => {
        if (link.machine.noise === 'failed') channel.reset()
      }, () => {
        channel.handshakeDone()
        session.active = true
        route.starting = false
        route.relayPending = false
        relay.switchAway()
        settle(true)
        this.updateHubDemand()
        this.publishNode(nodeId)
        this.sink.nodeReady(nodeId)
      })
      const session: DirectSession = { channel, link, active: false, settle }
      route.session = session
      channel.connect(manual)
    })
  }

  private closeDirectSession(route: DirectRoute): void {
    const session = route.session
    if (!session) return
    route.session = undefined
    session.channel.close()
    session.link.switchAway()
    session.settle(false)
  }

  private stopDirect(route: DirectRoute): void {
    clearTimeout(route.round?.pending?.timer)
    route.round = undefined
    const attempt = route.attempt
    route.attempt = undefined
    attempt?.wake?.()
    route.starting = false
    this.closeDirectSession(route)
  }

  private fallBackToHub(nodeId: string, route: DirectRoute): void {
    this.stopDirect(route)
    this.updateHubDemand()
    this.resumeRelay(nodeId, route)
    this.publishNode(nodeId)
  }

  private onDirectClosed(nodeId: string, route: DirectRoute, session: DirectSession, code: number): void {
    if (route.session !== session) return
    if (code === CLOSE_CODE.SUPERSEDED || code === CLOSE_CODE.REVOKED) {
      route.superseded = code === CLOSE_CODE.SUPERSEDED
      route.revoked = code === CLOSE_CODE.REVOKED
      route.relayPending = false
      this.stopDirect(route)
      this.links.get(nodeId)?.switchAway()
      if (route.revoked) {
        route.marker = undefined
        void this.deps.storage.deleteDirect(nodeId).catch(this.logDirectStorageError)
        this.publishHub()
      } else {
        this.updateHubDemand()
      }
      this.publishNode(nodeId)
      return
    }
    if (code === CLOSE_CODE.DIRECT_DISABLED) {
      route.disabledByNode++
      route.marker = undefined
      this.fallBackToHub(nodeId, route)
      void this.deps.storage.deleteDirect(nodeId).catch(this.logDirectStorageError)
      if (route.changing !== 'node') this.sink.directDisabled?.()
      return
    }
    if (!session.active) {
      this.closeDirectSession(route)
      return
    }
    this.stopDirect(route)
    if (!this.startDirectRound(nodeId, true)) this.fallBackToHub(nodeId, route)
  }

  private haltDirect(): void {
    for (const route of this.direct.values()) {
      this.stopDirect(route)
      route.superseded = false
      route.relayPending = false
    }
  }

  private reclaimDirect(): void {
    for (const [nodeId, route] of this.direct) {
      if (!route.superseded) continue
      route.superseded = false
      route.starting = true
      if (!this.startDirectRound(nodeId)) {
        route.starting = false
        this.resumeRelay(nodeId, route)
        this.publishNode(nodeId)
      }
    }
  }

  private hasDisplacedNode(): boolean {
    return [...this.direct.values()].some((route) => route.superseded)
  }

  // ---- hub 连接 ----

  private needsHub(): boolean {
    if (this.pairing || this.direct.size === 0) return true
    return [...this.direct.values()].some((route) => !route.starting && !route.round?.recovering && !route.superseded && !route.revoked && !route.session?.active)
  }

  private updateHubDemand(): void {
    if (!this.started) return
    if (this.needsHub()) {
      this.clearParkedRotationTimer()
      if (!this.reconnectTimer && !this.hubMachine.halt) this.connect()
    } else if (!this.rotationWindow) {
      if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
      this.reconnectTimer = null
      if (this.ws && this.rotateSends > 0 && this.canSend()) {
        // 已送出的轮换可能让旧 token 失效，给回执留出同样的时间。
        this.startRotationWindow()
      } else {
        if (this.closeHubSocket('local direct connections')) this.onClosed(1000, true)
        this.armParkedRotation()
      }
    }
    this.publishHub()
  }

  private closeHubSocket(reason: string): boolean {
    const ws = this.ws
    if (!ws) return false
    this.ws = null
    ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
    try {
      ws.close(1000, reason)
    } catch {
      // 浏览器可能已关闭了这条连接。
    }
    return true
  }

  private clearParkedRotationTimer(): void {
    clearTimeout(this.parkedRotationTimer)
    this.parkedRotationTimer = undefined
  }

  private allNodesDirect(): boolean {
    const paired = [...this.direct.values()].filter((route) => !route.revoked)
    return paired.length > 0 && paired.every((route) => route.session?.active)
  }

  private armParkedRotation(): void {
    const identity = this.identity
    if (!this.started || !identity?.device_token || this.hubMachine.halt || this.parkedRotationTimer || this.rotationWindow) return
    if (!this.allNodesDirect()) return
    const now = Date.now()
    const wait = tokenRotationDue(identity.device_token_issued_at_ms, now) ? 0 : identity.device_token_issued_at_ms! + TOKEN_MAX_AGE_MS - now
    this.parkedRotationTimer = setTimeout(() => {
      this.parkedRotationTimer = undefined
      void this.rotateWhileParked()
    }, Math.min(Math.max(wait, this.nextParkedRotationAt - now), ROTATE_RECHECK_MS))
  }

  private async rotateWhileParked(): Promise<void> {
    await this.adoptStoredToken(false)
    if (!this.started || !this.allNodesDirect() || this.needsHub() || this.ws || this.rotationWindow || this.hubMachine.halt) return
    if (!this.identity?.device_token || !tokenRotationDue(this.identity.device_token_issued_at_ms, Date.now())) {
      this.armParkedRotation()
      return
    }
    this.startRotationWindow()
    this.connect()
  }

  private startRotationWindow(): void {
    this.nextParkedRotationAt = Date.now() + ROTATE_RECHECK_MS
    this.rotationWindow = setTimeout(() => this.finishParkedRotation(), DIRECT_ROTATION_WINDOW_MS)
  }

  private finishParkedRotation(): void {
    clearTimeout(this.rotationWindow)
    this.rotationWindow = undefined
    if (!this.needsHub()) this.rotateSends = 0
    this.updateHubDemand()
  }

  private canSend(): boolean {
    return this.hubMachine.phase === 'hub_authed' && this.ws?.readyState === WS_OPEN
  }

  private dispatchHub(e: HubEvent): void {
    this.hubMachine = hubReduce(this.hubMachine, e, this.deps.rng)
    this.publishHub()
    for (const id of this.links.keys()) this.publishNode(id)
  }

  private connect(): void {
    if (!this.started || !this.identity || (this.suspended && !this.rotationWindow)) return
    if (this.ws || (!this.needsHub() && !this.rotationWindow)) return
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
    this.reconnectTimer = null
    this.dispatchHub({ type: 'connect' })
    mark('hub.connect')
    let ws: WebSocketLike
    try {
      ws = this.deps.wsFactory(this.deps.wsUrl())
    } catch {
      this.onClosed(1006)
      return
    }
    ws.binaryType = 'arraybuffer'
    this.ws = ws
    ws.onopen = () => {
      if (this.ws !== ws) return
      mark('hub.ws_open')
      this.sendAuth()
      this.authTimer = setTimeout(() => ws.close(4005, 'auth timeout'), 10_000)
    }
    ws.onmessage = (ev) => {
      if (this.ws !== ws) return
      this.lastFrameAt = Date.now()
      this.frameCount++
      this.armProbe()
      if (!(ev.data instanceof ArrayBuffer) && !(ev.data instanceof Uint8Array)) return
      this.onFrame(ev.data instanceof Uint8Array ? ev.data : new Uint8Array(ev.data))
    }
    ws.onclose = (ev) => {
      if (this.ws !== ws) return
      this.ws = null
      this.onClosed(ev.code)
    }
    ws.onerror = () => {
      /* close 事件随后会来 */
    }
  }

  private clientInfo(): ClientInfo {
    return {
      name: this.identity?.device_name ?? defaultDeviceName(),
      kind: 'web',
      platform: 'browser',
      version: APP_VERSION,
      origin: this.deps.origin ? this.deps.origin() : location.origin,
    }
  }

  private sendAuth(): void {
    const id = this.identity!
    this.wsAuthName = id.device_name
    this.authToken = id.device_token ?? null
    const auth: Control = {
      type: 'auth',
      device_token: id.device_token ?? null,
      protocol_version: PROTOCOL_VERSION,
      client: this.clientInfo(),
    }
    this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl(auth)))
  }

  private rawSend(env: Envelope): boolean {
    if (!this.ws || this.ws.readyState !== WS_OPEN) return false
    try {
      this.ws.send(encodeEnvelope(env))
      return true
    } catch {
      return false
    }
  }

  private onClosed(code: number, parked = false): void {
    if (this.authTimer) clearTimeout(this.authTimer)
    if (this.stableTimer) clearTimeout(this.stableTimer)
    this.authTimer = this.stableTimer = null
    this.clearRotateTimer()
    this.clearProbeTimer()
    this.hubPing = false
    this.pendingPing?.settle(false)
    this.sender.clear()
    this.onlinePeers.clear()
    for (const l of this.links.values()) l.hubDown()
    this.pairMailbox?.close()
    // 只有吊销（4004）作废 token；账号被停用（4006）不清，恢复之后凭原来的 token 重连（hub.md § 2.7）
    if (code === CLOSE_CODE.REVOKED || code === CLOSE_CODE.SUSPENDED) this.haltDirect()
    if (code === CLOSE_CODE.REVOKED) void this.forgetToken(null)
    // 主动断开（页面在后台）不是失败：不计退避，也不安排重连
    this.dispatchHub(parked || (this.suspended && code !== CLOSE_CODE.REVOKED && code !== CLOSE_CODE.SUSPENDED) ? { type: 'suspend' } : { type: 'closed', code })
    this.scheduleReconnect()
  }

  private scheduleReconnect(): void {
    if (!this.started || this.suspended || !this.needsHub()) return
    const delay = this.hubMachine.retryInMs
    if (delay === null) return
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null
      this.connect()
    }, delay)
  }

  /** 用户在「被别的标签页顶掉」横幅上点了「在此使用」，或者页面回到前台。 */
  takeOver(): void {
    if (!this.started) return
    this.suspended = false
    if (!this.ws) {
      if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
      this.reconnectTimer = null
      this.hubMachine = { ...this.hubMachine, halt: null, attempt: 0, retryInMs: 0 }
    }
    if (this.hasDisplacedNode()) this.reclaimDirect()
    this.updateHubDemand()
  }

  /**
   * 页面在后台满 30 秒（spec/web.md § 7）：主动断开和 hub 的连接，也不再自动重连，直到 `onVisible()`。
   * 手机上被冻结 / 挂起的页面收不到信封，浏览器的网络层却还会替它回 WebSocket 的 ping；不断开，hub 会一直以为这台浏览器在线，
   * 一条 Web Push 也不发。断开后 hub 看它「不在」，`notify` 就走推送。
   *
   * 正在配对 / 接入（`pairing`）、或还有请求在路上时不断开，返回 false，调用方稍后再试；
   * 没启动 / 已经断开着的返回 true（该做的都做了：已断开的只取消排队中的重连）。
   */
  suspendForBackground(): boolean {
    if (!this.started) return true
    if (this.pairing || this.rotationWindow || [...this.direct.values()].some((route) => route.changing)) return false
    if ([...this.links.values()].some((l) => l.rpc.pendingCount > 0)) return false
    this.suspended = true
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
    this.reconnectTimer = null
    this.clearProbeTimer()
    const ws = this.ws
    if (!ws) {
      this.dispatchHub({ type: 'suspend' })
      return true
    }
    this.ws = null
    ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
    try {
      ws.close(1000, 'page in background')
    } catch {
      /* ignore */
    }
    this.onClosed(1000)
    return true
  }

  /** 页面回到前台：断了立即重连（含后台时主动断开的那种）；还连着的话探测一下节点，半死不活的连接强制重连。 */
  async onVisible(): Promise<void> {
    if (!this.started) return
    this.suspended = false
    if (this.hasDisplacedNode()) this.reclaimDirect()
    if (!this.ws) this.dispatchHub({ type: 'visible' })
    for (const nodeId of this.direct.keys()) this.startDirectRound(nodeId)
    if (!this.ws) {
      if (this.hubMachine.retryInMs === 0) {
        if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
        this.connect()
      }
      return
    }
    this.publishHub()
    this.armProbe() // 回到前台：重新开始数 30 秒
    await this.probe(VISIBLE_PROBE_IDLE_MS)
  }

  /**
   * 浏览器的网络回来了（window 的 `online` 事件）：hub 断着就立即重连，不等退避；还连着就探一下——
   * 网络可能在 socket 底下换过（Wi-Fi 切蜂窝、出了隧道），连接看着是开的，其实已经死了。
   * 页面还在后台、连接是我们为了后台主动断的（`suspendForBackground`）时什么都不做：回到前台再说。
   * 有终态时也不重连：`online` 在每个标签页里同时来，被别的标签页顶掉的那个不能借它把连接夺回去
   * （只有页面回到前台或用户点「在此使用」才夺回）。
   */
  async onOnline(): Promise<void> {
    if (!this.started || this.suspended) return
    if (!this.ws) {
      if (this.hubMachine.halt) return
      this.dispatchHub({ type: 'visible' })
      if (this.hubMachine.retryInMs === 0) {
        if (this.reconnectTimer) clearTimeout(this.reconnectTimer)
        this.connect()
      }
      return
    }
    // 浏览器刚说网络变了：不管最近有没有帧都探一下（`onVisible` 那 20 秒的门槛在这里没有意义）
    await this.probe(0)
  }

  private clearProbeTimer(): void {
    if (this.probeTimer) clearTimeout(this.probeTimer)
    this.probeTimer = null
  }

  /** 排一次探测：`ms` 之后到点；到点时按最后一帧重新算，收到过帧就把剩下的时间数完再探。 */
  private scheduleProbe(ms: number): void {
    this.probeTimer = setTimeout(() => {
      this.probeTimer = null
      if (!this.started || this.suspended || !this.pageVisible()) return
      const left = IDLE_PROBE_MS - (Date.now() - this.lastFrameAt)
      if (left > 0) this.scheduleProbe(left)
      else {
        // 这一轮没发出去（正在配对、没有就绪的链路、hub 还没认证）：连接还开着就接着数，别等下一帧——静默死掉的 socket 不会再来帧
        void this.probe(0).then((sent) => {
          if (!sent && this.ws) this.armProbe()
        })
      }
    }, ms)
  }

  /** 没有定时器在数的时候排一个（收到帧、回到前台时调用）：一帧一帧地重排太浪费，收到帧只更新 `lastFrameAt`。 */
  private armProbe(): void {
    if (this.probeTimer) return
    if (!this.started || this.suspended || !this.needsHub() || !this.pageVisible()) return
    this.scheduleProbe(IDLE_PROBE_MS)
  }

  private pageVisible(): boolean {
    return this.deps.visible ? this.deps.visible() : document.visibilityState === 'visible'
  }

  /**
   * 向 hub 发 `ping { id }`，等同 id 的 `pong`，看这条连接是不是还活着（浏览器发不了 WebSocket ping）：
   * `PROBE_TIMEOUT_MS` 之内没有 `pong`、而且这期间一帧都没收到，才强制重连；收到了别的帧就当它还活着。
   * 探测的是到 hub 的连接，和任何节点是否就绪、是否响应无关。hub 没有在 `auth_ok` 里声明 `ping`（旧版本）时不探测，返回 false。
   * `idleMs` 是「多久没收到帧才值得探」：探测定时器排好的那一轮传 0（它已经等够了），回到前台时传 `VISIBLE_PROBE_IDLE_MS`。
   * 同一时刻只有一个探测在途；正在配对 / 接入时不探：强制重连会把进行中的握手掐断（和 `suspendForBackground` 同一条理由）。
   */
  private async probe(idleMs: number): Promise<boolean> {
    if (this.probing) return true // 在途的那一个收尾时会自己重新排
    if (!this.started || this.suspended || !this.needsHub() || this.pairing || this.enrollRun) return false
    if (!this.ws || this.hubMachine.phase !== 'hub_authed' || !this.hubPing) return false
    if (!this.pageVisible() || (idleMs > 0 && Date.now() - this.lastFrameAt < idleMs)) return false
    const id = ++this.pingId
    const ws = this.ws
    const framesAtSend = this.frameCount
    let timer: ReturnType<typeof setTimeout> | null = null
    const answered = new Promise<boolean>((resolve) => {
      this.pendingPing = { id, settle: resolve }
      timer = setTimeout(() => resolve(false), PROBE_TIMEOUT_MS)
    })
    this.probing = true
    try {
      if (!this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl({ type: 'ping', id })))) return false
      const got = await answered
      // 没有 pong，但等待期间还在收帧：连接是活的，不重连；发 ping 的那条 socket 已经关了 / 被换掉，也不重连新的那条
      if (!got && this.ws === ws && this.frameCount === framesAtSend) this.forceReconnect()
    } finally {
      if (timer) clearTimeout(timer)
      this.pendingPing = null
      this.probing = false
      if (this.ws) this.armProbe() // 没收到帧、也没重连时，定时器已经用掉了：重新开始数；已经断开就不排
    }
    return true
  }

  /** 强制断开并立即重连（用户点「重试」/ 探测失败）。 */
  forceReconnect(): void {
    if (!this.started) return
    this.suspended = false
    const ws = this.ws
    if (ws) {
      this.ws = null
      ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
      try {
        ws.close(1000, 'reconnect')
      } catch {
        /* ignore */
      }
      this.onClosed(1006)
      this.hubMachine = { ...this.hubMachine, attempt: 0, retryInMs: 0 }
      this.scheduleReconnect()
    } else {
      this.hubMachine = { ...this.hubMachine, halt: null, attempt: 0, retryInMs: 0 }
      this.connect()
    }
  }

  /**
   * hub 不认这个设备了：丢掉内存里的 token、设备 id 和签发时间，并清掉库里的。
   * `rejected` 是 hub 说 `invalid` 的那份 token：内存里已经换成别的 token（`adoptStoredToken`）就什么都不做。
   * 设备被吊销时传 `null`（它所有的 token 都作废）。两种情况下库里的 token 如果已经不是内存里这份
   * （别的标签页轮换过 / 重新配对过）都不碰库：那份不是我们该清的（`db.clearDeviceToken`）。
   */
  private async forgetToken(rejected: string | null): Promise<void> {
    // 停掉之后（比如「退出并移除本设备」正在清库）不能再写存储，否则会把刚删掉的库又建出来
    if (!this.started || !this.identity?.device_token) return
    if (rejected && this.identity.device_token !== rejected) return
    const gone = this.identity.device_token
    const { device_token: _t, device_token_issued_at_ms: _i, device_id: _d, ...rest } = this.identity
    this.identity = rest
    this.deviceId = null
    try {
      await this.deps.storage.clearDeviceToken(gone)
    } catch (e) {
      // 别的标签页刚清掉了本地库（本标签页的库已被禁用）或存储不可写：别抛成未处理的 rejection
      console.warn('anycon: could not persist clearing the device token', e)
    }
  }

  /**
   * 同一个浏览器的别的标签页可能已经轮换过 device token 并落盘，库里的比内存里的新：并入内存身份，返回是否换了 token。
   * 只认同一个设备身份（Noise 公钥相同）。`force`：我们手里这份刚被 hub 拒绝，库里有任何不同的 token 都换上；
   * 否则只换签发时间更晚的（轮换之前先看一眼，别替别的标签页重复轮换）。
   */
  private async adoptStoredToken(force: boolean): Promise<boolean> {
    const cur = this.identity
    if (!cur?.device_token) return false
    let stored: db.IdentityRecord | undefined
    try {
      stored = await this.deps.storage.loadIdentity()
    } catch {
      return false
    }
    if (!stored?.device_token || stored.device_token === cur.device_token) return false
    if (!this.started || this.identity?.device_token !== cur.device_token) return false // 等库的时候身份已经变了
    if (!bytesEqual(stored.static_keypair.public, cur.static_keypair.public)) return false
    if (!force && (stored.device_token_issued_at_ms ?? 0) <= (cur.device_token_issued_at_ms ?? 0)) return false
    const { device_id: _d, device_token_issued_at_ms: _i, ...rest } = cur
    this.identity = {
      ...rest,
      device_token: stored.device_token,
      ...(stored.device_token_issued_at_ms !== undefined ? { device_token_issued_at_ms: stored.device_token_issued_at_ms } : {}),
      ...((stored.device_id ?? cur.device_id) !== undefined ? { device_id: stored.device_id ?? cur.device_id } : {}),
    }
    return true
  }

  // ---- device token 轮换（spec/web.md § 6.4） ----

  private clearRotateTimer(): void {
    if (this.rotateTimer) clearTimeout(this.rotateTimer)
    this.rotateTimer = null
  }

  /**
   * `auth_ok` 之后立刻调用一次，之后按需自己排下一次：token 到期就发 `rotate_token`。
   * 头 `ROTATE_QUICK_SENDS` 次之间隔 `ROTATE_RETRY_MS`（hub 同一设备 1 分钟内只轮换一次，多余的请求不回复，所以重发的
   * 间隔要比这长；回执在同一条连接上丢了也有机会补上，重连之后不行：用旧 token 认证的连接不能轮换），之后以及没到期时每 `ROTATE_RECHECK_MS` 看一次、到期就再发：
   * 一直开着的标签页超过 30 天也会轮换，hub 一直不回复也只是每小时一帧。没有 device token 的连接（临时连接）不发。
   */
  private async checkRotation(): Promise<void> {
    this.clearRotateTimer()
    const ws = this.ws
    let delay = ROTATE_RECHECK_MS
    if (this.identity?.device_token) {
      await this.adoptStoredToken(false)
      // 等库的时候连接可能已经换了（新连接有自己的检查）或停了
      if (!this.started || this.ws !== ws || this.hubMachine.phase !== 'hub_authed') return
      const id = this.identity
      if (id?.device_token && tokenRotationDue(id.device_token_issued_at_ms, Date.now())) {
        if (this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl({ type: 'rotate_token' })))) {
          this.rotateSends += 1
          delay = this.rotateSends < ROTATE_QUICK_SENDS ? ROTATE_RETRY_MS : ROTATE_RECHECK_MS
        }
      } else {
        this.rotateSends = 0 // 不到期了（轮换成功 / 别的标签页轮换过）：下一个 30 天重新数
      }
    }
    if (!this.started || this.ws !== ws || this.hubMachine.phase !== 'hub_authed') return
    this.rotateTimer = setTimeout(() => void this.checkRotation(), delay)
  }

  /**
   * hub 轮换了 device token（回应我们的 `rotate_token`），新 token 只传这一次：新 token 和签发时间作为一份身份一次写入库，
   * 内存里马上换上，之后的重连用它。写库失败也不回退——旧 token 在 hub 只再保留 60 秒，回退没有意义，只能大声说出来。
   * hub 不会给没有 device token 的连接发这条，收到就忽略。
   */
  private onTokenRotated(token: string): void {
    const id = this.identity
    if (!this.started || !id?.device_token || !token) return
    const next: db.IdentityRecord = { ...id, device_token: token, device_token_issued_at_ms: Date.now() }
    this.identity = next
    this.rotateSends = 0
    this.deps.storage
      .saveIdentity(next)
      .catch((e: unknown) =>
        console.warn('anycon: could not persist the rotated device token; the previous token stops working within a minute, so reloading this page may require pairing again', e),
      )
    if (this.rotationWindow) this.finishParkedRotation()
  }

  /** 后台落盘身份。失败要看得见：丢了 token 轮换意味着下次启动认证失败。 */
  private persistIdentity(rec: db.IdentityRecord): void {
    if (!this.started) return
    this.deps.storage.saveIdentity(rec).catch((e: unknown) => console.warn('anycon: could not persist the device identity', e))
  }

  // ---- 出站 ----

  private sendEnvelope(to: string, kind: Envelope['kind'], body: Uint8Array): number | null {
    if (!this.canSend() || !this.deviceId) return null
    const seq = ++this.seq
    this.sender.send(seq, to, kind, encodeEnvelope(makeEnvelope(this.deviceId, to, kind, seq, body)))
    return seq
  }

  /**
   * hub 丢弃了我们的某个 `data` 信封。`Dropped` 每连接每秒至多一条（不是每个被丢的 seq 都有），它是「发错东西」的信号：
   * `too_large` = 没分片（我们的 bug），`not_paired` = 配对关系不对，`rate_limited` = 发太快。
   * 所以**不据此逐条重发**（`backpressure` 才是「稍后重发同一片」）；少了一片 Noise 序列就断了，直接作废这个节点的传输、重新握手
   * （发送暂停由 `rate_limited` 控制消息负责）。UI 层通过 `sink.dropped` 提示用户。
   */
  private onDropped(seq: number, reason: DropReason): void {
    const entry = this.sender.lookup(seq)
    if (reason === 'too_large') console.error(`anycon: hub dropped envelope ${seq} as too large - a data envelope exceeded the hub limit (fragmentation bug)`)
    else console.warn(`anycon: hub dropped envelope ${seq} (${reason})`)
    this.sink.dropped?.(reason, entry?.to ?? null)
    if (!entry) return
    this.sender.forget(seq)
    if (entry.dead) return // 那条传输早就作废重握手了，别连累现在这条
    const link = this.relayLink(entry.to)
    link?.undeliverable(seq)
    link?.resetTransport(`hub dropped an envelope (${reason})`)
  }

  // ---- 入站 ----

  private onFrame(bytes: Uint8Array): void {
    let env: Envelope
    try {
      env = decodeEnvelope(bytes)
    } catch {
      return
    }
    switch (env.kind) {
      case 'control': {
        let msg: Control
        try {
          msg = decodeControl(env.body)
        } catch {
          return
        }
        this.onControl(msg)
        return
      }
      case 'handshake': {
        if (this.pairMailbox && this.pairing && env.from === this.pairPeer) {
          this.pairMailbox.push({ t: 'handshake', body: env.body })
          return
        }
        this.relayLink(env.from)?.onHandshake(env.body)
        return
      }
      case 'data':
        if (this.pairMailbox && this.pairing && this.pairDonePeer !== null && env.from === this.pairDonePeer) {
          this.pairMailbox.push({ t: 'data', from: env.from, body: env.body })
          return
        }
        this.relayLink(env.from)?.onData(env.body)
        return
      case 'notify':
        if (this.relayLink(env.from)) this.onNotify(env)
        return
    }
  }

  /** 明文通知只含类别和会话 id，前后台显示规则由页面处理。 */
  private onNotify(env: Envelope): void {
    const body = decodeNotifyBody(env.body)
    if (body) this.sink.notify?.(env.from, body)
  }

  private onControl(msg: Control): void {
    switch (msg.type) {
      case 'pong':
        if (this.pendingPing?.id === msg.id) this.pendingPing.settle(true)
        return
      case 'auth_ok': {
        mark('hub.auth_ok')
        this.hubPing = msg.ping === true
        if (this.authTimer) clearTimeout(this.authTimer)
        this.authTimer = null
        const hadDeviceId = this.deviceId !== null
        this.deviceId = msg.device_id
        if (this.identity?.device_token && this.identity.device_id !== msg.device_id) {
          this.identity = { ...this.identity, device_id: msg.device_id }
          this.persistIdentity(this.identity)
        }
        this.dispatchHub({ type: 'auth_ok' })
        if (this.stableTimer) clearTimeout(this.stableTimer)
        this.stableTimer = setTimeout(() => this.dispatchHub({ type: 'stable' }), STABLE_AFTER_MS)
        this.rotateSends = 0
        void this.checkRotation()
        if (msg.quota) this.sink.quota?.(msg.quota)
        const online = new Set(msg.peers_online)
        this.onlinePeers.clear()
        for (const id of online) this.onlinePeers.add(id)
        for (const id of this.links.keys()) {
          // 旧身份缺设备 id 时，要等 auth_ok 补齐才能构造直连信封。
          const route = !hadDeviceId ? this.direct.get(id) : undefined
          if (route && this.directMarker(id)) {
            route.starting = true
            if (!this.startDirectRound(id)) route.starting = false
          }
          if (online.has(id)) this.relayPeerOnline(id)
          else this.relayLink(id)?.peerOffline()
        }
        return
      }
      case 'auth_fail':
        this.onAuthFail(msg.reason)
        return
      case 'peer_online':
        this.onlinePeers.add(msg.device)
        this.startDirectRound(msg.device)
        this.relayPeerOnline(msg.device)
        return
      case 'peer_offline':
        this.onlinePeers.delete(msg.device)
        this.relayLink(msg.device)?.peerOffline()
        return
      case 'undeliverable':
        this.relayLink(msg.to)?.undeliverable(msg.seq)
        this.sender.onUndeliverable(msg.seq)
        return
      case 'backpressure':
        this.sender.onBackpressure(msg.to, msg.seq)
        return
      case 'rate_limited':
        this.sender.onRateLimited(msg.retry_after_ms)
        return
      case 'quota_update':
        this.sink.quota?.(msg.quota)
        return
      case 'token_rotated':
        this.onTokenRotated(msg.device_token)
        return
      case 'pair_matched':
        this.pairMailbox?.push({ t: 'matched', peer: msg.peer, role: msg.role })
        return
      case 'pair_failed':
        this.pairMailbox?.push({ t: 'failed', reason: msg.reason })
        return
      case 'pair_done':
        if (this.pairing) this.pairDonePeer = msg.peer
        this.pairMailbox?.push({ t: 'done', peer: msg.peer, deviceId: msg.device_id, deviceToken: msg.device_token })
        return
      case 'enroll_started':
        this.pairMailbox?.push({ t: 'enroll_started', enrollId: msg.enroll_id, node: msg.node, expiresAtMs: msg.expires_at_ms })
        return
      case 'enroll_failed':
        // 我们自己取消的会话，hub 再回的 `not_found` 回执：不是后来那一次接入的失败
        if (msg.enroll_id && this.staleEnrollIds.includes(msg.enroll_id)) return
        this.pairMailbox?.push({ t: 'enroll_failed', enrollId: msg.enroll_id ?? null, reason: msg.reason })
        return
      case 'dropped':
        this.onDropped(msg.seq, msg.reason)
        return
      default:
        return
    }
  }

  private onAuthFail(reason: AuthFailReason): void {
    const rejected = this.authToken
    if (reason === 'invalid' && rejected) {
      // 先别下结论：同一个浏览器的另一个标签页可能刚轮换过 token、新的已经在库里，这份只是过期了的旧 token
      this.dropWsAfterAuthFail()
      void this.recoverFromInvalidToken(rejected)
      return
    }
    if (reason === 'revoked' || reason === 'suspended') this.haltDirect()
    // 设备被吊销，它的所有 token 都作废，不分哪一份。`suspended`（账号被停用）不清：恢复之后照常能连
    if (reason === 'revoked') void this.forgetToken(null)
    this.dispatchHub({ type: 'auth_fail', reason })
    this.dropWsAfterAuthFail()
    this.scheduleReconnect()
  }

  /** hub 随后会关连接；这里主动关，免得等 close 事件。 */
  private dropWsAfterAuthFail(): void {
    if (this.authTimer) clearTimeout(this.authTimer)
    this.authTimer = null
    this.clearProbeTimer()
    if (this.ws) {
      const ws = this.ws
      this.ws = null
      ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
      try {
        ws.close(1000, 'auth failed')
      } catch {
        /* ignore */
      }
      this.sender.clear()
      for (const l of this.links.values()) l.hubDown()
      this.pairMailbox?.close()
    }
  }

  /**
   * hub 说 `rejected` 这份 token 无效。库里有别的 token（别的标签页轮换过）就换上它、马上重连；
   * 没有才当作真的失效：清掉、停在「需要重新配对」。
   */
  private async recoverFromInvalidToken(rejected: string): Promise<void> {
    await this.adoptStoredToken(true)
    if (!this.started) return
    const cur = this.identity?.device_token
    if (cur && cur !== rejected) {
      this.hubMachine = { ...this.hubMachine, halt: null, attempt: 0, retryInMs: 0 }
      this.connect()
      return
    }
    this.haltDirect()
    await this.forgetToken(rejected)
    this.dispatchHub({ type: 'auth_fail', reason: 'invalid' })
    this.scheduleReconnect()
  }

  // ---- 设备名 ----

  async setDeviceName(name: string): Promise<void> {
    if (!this.identity) return
    this.identity = { ...this.identity, device_name: name }
    await this.deps.storage.saveIdentity(this.identity)
    this.publishHub()
  }

  // ---- 配对（joiner：XXpsk3 initiator） ----

  /**
   * 用短码配对一个节点（ADR-29）。成功后节点和新的设备身份都已写入存储。
   *
   * 1. 短码只在本地用：`derivePairSecrets(code)`（一次 Argon2id）得到 `match_id`（发给 hub 撮合）和 PSK，hub 看不到短码；
 *    PSK 在握手对象建好后立刻清零；
   * 2. XXpsk3 握手完成、`pair_confirm` / `pair_done` 之后，**等 daemon 经这条 PSK 绑定的 Noise 传输发来 `pair.ack`**
   *    （30 秒），校验 `peer_id == 我的正式 id`、`node_id == PairDone.peer`、`fingerprint == 握手得到的公钥指纹`，
   *    全部通过才落盘节点。hub 伪造 `pair_done` 骗不到这一步；
   * 3. 本机已有同 id 的节点而公钥不同：失败，不覆盖。
   *
   * `report` 报告进度，UI 据此画「连接 → 派生密钥 → 撮合中 → 握手中 → 确认中 → 校验中 → 完成」。
   */
  async pair(code: string, deviceName: string, report: (stage: PairStage) => void = () => {}): Promise<PairResult> {
    if (this.pairing) throw new PairError('cancelled', 'another pairing is in progress')
    if (!this.started || !this.identity || !this.crypto || !this.keypair) throw new PairError('no_identity')
    const crypto = this.crypto
    const normalized = crypto.normalizeCode(code)
    if (!isValidPairCode(normalized)) throw new PairError('invalid_code')
    this.pairing = true
    let mb: Mailbox<PairEvent> | null = null
    // PSK 只在握手对象建好之前需要；任何路径退出都要清零
    let psk: Uint8Array | null = null
    try {
      report('connecting')
      // 设备被吊销后 token 已清掉：以临时连接重新上线才能配对
      if ((this.hubMachine.halt || this.suspended) && !this.ws) this.takeOver()
      // 设备名在 Auth 里带给 hub：改了名要重新认证一次
      if (deviceName && deviceName !== this.identity.device_name) {
        await this.setDeviceName(deviceName)
        if (this.ws) this.forceReconnect()
      }
      this.connect()
      await this.waitAuthed(15_000)

      // 一次 Argon2id 同时得到 match_id 和 PSK。退回主线程算的时候会卡住页面，所以先让 UI 画出这一步
      report('deriving')
      await (this.deps.yieldToPaint ?? nextPaint)()
      let matchId: string
      let pskBytes: Uint8Array
      try {
        const secrets = await this.kdf(crypto).derivePairSecrets(normalized)
        matchId = secrets.matchId
        pskBytes = psk = secrets.psk
      } catch (e) {
        // 短码前面已经校验过，走到这里是派生本身失败（比如分配不出 64 MiB 内存）
        throw new PairError('handshake_failed', `could not derive the pairing keys: ${(e as Error).message}`)
      }

      mb = new Mailbox<PairEvent>()
      this.pairMailbox = mb

      report('matching')
      if (!this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl({ type: 'pair_join', match_id: matchId })))) throw new PairError('hub_unavailable')

      const matched = await this.expect(mb, ['matched', 'failed'], PAIR_STEP_TIMEOUT_MS)
      if (matched.t === 'failed') throw new PairError(matched.reason)
      if (matched.t !== 'matched' || matched.role !== 'joiner') throw new PairError('handshake_failed', 'unexpected role')
      const peer = matched.peer
      this.pairPeer = peer

      report('handshaking')
      let hello: NodeHello = {}
      let hs: Handshake | null = this.crypto.pairing('initiator', this.keypair, pskBytes)
      pskBytes.fill(0) // 握手对象已经拷走了它
      psk = null
      let transport: Transport | null = null
      try {
        this.sendRaw(peer, 'handshake', hs.write())
        const m2 = await this.expect(mb, ['handshake', 'failed'], PAIR_STEP_TIMEOUT_MS)
        if (m2.t === 'failed') throw new PairError(m2.reason)
        if (m2.t !== 'handshake') throw new PairError('handshake_failed')
        try {
          // 消息 2 的 payload 是 daemon 的自我介绍 {name, version}（此时还没被 PSK 证实，只当作后备）；
          // 消息 3 的 payload 是我们的 ClientInfo（daemon 靠它知道设备显示名）
          hello = parseNodeHello(hs.read(m2.body))
          this.sendRaw(peer, 'handshake', hs.write(encodeJson(this.clientInfo())))
        } catch (e) {
          if (e instanceof PairError) throw e
          throw new PairError('handshake_failed', (e as Error).message)
        }
        if (!hs.isFinished()) throw new PairError('handshake_failed', 'handshake incomplete')
        const remote = hs.remotePublic()
        if (!remote) throw new PairError('handshake_failed', 'no remote key')
        // 这条 PSK 绑定的传输是校验 `pair.ack` 的唯一依据
        transport = hs.intoTransport()
        hs = null

        report('confirming')
        this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl({ type: 'pair_confirm', peer })))
        const done = await this.expect(mb, ['done', 'failed'], PAIR_STEP_TIMEOUT_MS)
        if (done.t === 'failed') throw new PairError(done.reason)
        if (done.t !== 'done') throw new PairError('handshake_failed')

        return await this.finishPairing(mb, done, transport, remote, hello.name, report)
      } finally {
        hs?.free()
        transport?.free()
      }
    } catch (e) {
      if (e instanceof PairError) throw e
      if (e instanceof MailboxTimeout) throw new PairError('timeout')
      if (e instanceof MailboxClosed) throw new PairError('hub_unavailable')
      throw e
    } finally {
      psk?.fill(0)
      this.pairing = false
      this.pairPeer = null
      this.pairDonePeer = null
      mb?.close()
      if (mb && this.pairMailbox === mb) this.pairMailbox = null
      this.updateHubDemand()
    }
  }

  /**
   * 配对 / 接入的收尾（`pair_done` 之后）：落盘新身份、核对已有节点的公钥、等 daemon 经这条 PSK 绑定的传输发来的
   * `pair.ack` 并校验，全部通过才登记节点。`pair()` 和 `enroll()` 共用——两条路径的落盘和钉公钥规则一字不差（ADR-36）。
   * 失败时不留下节点；身份可能已经升级成正式设备（hub 已经签发了 token），这是对的，下次重试不用再临时登录。
   */
  private async finishPairing(
    mb: Mailbox<PairEvent>,
    done: PairDoneEvent,
    transport: Transport,
    remote: Uint8Array,
    helloName: string | undefined,
    report: (stage: 'verifying' | 'done') => void,
  ): Promise<PairResult> {
    const crypto = this.crypto
    if (!this.identity || !crypto) throw new PairError('no_identity')
    const id = this.identity
    const issued = !!done.deviceToken && done.deviceToken !== id.device_token
    const next: db.IdentityRecord = {
      ...id,
      device_id: done.deviceId ?? id.device_id,
      device_token: done.deviceToken ?? id.device_token,
      // 新 token 是此刻签发的；沿用旧 token 就沿用它的签发时间
      ...(issued ? { device_token_issued_at_ms: Date.now() } : {}),
    }
    if (!next.device_token) throw new PairError('no_identity', 'hub did not issue a device token')
    this.identity = next
    // PairDone 之后同一条连接就是正式设备：后续信封的 from 立刻换成正式 id（旧的临时 id 不再有效）
    if (done.deviceId) this.deviceId = done.deviceId
    await this.deps.storage.saveIdentity(next)
    // 注意：host 若是还没有正式身份的 daemon，PairMatched.peer 是它的临时 id，PairDone.peer 才是正式 id
    const nodeId = done.peer
    const myId = this.deviceId

    // 已有同 id 的节点而公钥不同：只能让用户先移除，绝不静默覆盖固定的公钥
    const existing = (await this.deps.storage.loadNodes()).find((n) => n.node_id === nodeId)
    if (existing && !bytesEqual(existing.public_key, remote)) throw new PairError('key_changed')

    report('verifying')
    const ack = await this.awaitPairAck(mb, transport, nodeId, myId, crypto.fingerprint(remote))

    const now = Date.now()
    const rec: db.NodeRecord = {
      node_id: nodeId,
      // 认证过的名字（ack）优先于握手消息 2 里没被证实的自我介绍
      name: cleanName(ack.name) || helloName || `Node ${nodeId.slice(0, 8)}`,
      public_key: remote,
      paired_at: existing?.paired_at ?? now,
      last_seen: now,
    }
    await this.deps.storage.saveNode(rec)
    this.sink.nodeAdded?.(rec)
    this.attachNode(rec)
    this.publishHub()
    report('done')
    this.pairing = false
    this.pairMailbox = null
    // hub 会紧接着发 PeerOnline（每次 PeerOnline 都意味着重新握手）；旧版本 hub 不发的话，1.5 秒后自己发起 IK 握手。
    setTimeout(() => {
      const l = this.relayLink(nodeId)
      // 这 1.5 秒里设备可能已被吊销、正以临时连接重新配对：那时发 IK 会混进配对握手
      if (l && !l.machine.peerOnline && this.canLinkSend(nodeId)) l.peerOnline()
    }, 1500)
    return { nodeId, publicKey: remote }
  }

  /**
   * 等 daemon 经配对传输发来的第一条通知 `pair.ack` 并校验。
   * 非法框架、无法解密的旧链路残留或 hub 伪造的数据直接忽略，继续等待确认；
   * 解密成功后的标记或解压错误已消耗 nonce，必须结束配对并释放传输。
   * 解得开但内容对不上 → `ack_invalid`。
   */
  private async awaitPairAck(mb: Mailbox<PairEvent>, transport: Transport, nodeId: string, myId: string | null, fingerprint: string): Promise<PairAck> {
    const deadline = Date.now() + PAIR_ACK_TIMEOUT_MS
    const reassembler = new Reassembler()
    for (;;) {
      // 邮箱里的排队消息不会启动超时定时器，持续的无效流量也必须受总期限约束。
      const remaining = deadline - Date.now()
      if (remaining <= 0) throw new PairError('timeout')
      const ev = await this.expect(mb, ['data', 'failed'], remaining)
      if (ev.t === 'failed') throw new PairError(ev.reason)
      if (ev.t !== 'data' || ev.from !== nodeId) continue
      let ciphertext: Uint8Array | undefined
      try {
        ciphertext = reassembler.push(decodeFrame(ev.body))
      } catch {
        reassembler.clear()
        continue
      }
      if (!ciphertext) continue
      let plain: Uint8Array
      try {
        plain = transport.open(ciphertext)
      } catch (error) {
        // 旧连接的在途流量或 hub 伪造的数据没有消耗 nonce，仍可等待真正的确认。
        if (error instanceof OpenError && !error.nonceConsumed) {
          reassembler.clear()
          continue
        }
        throw new PairError('handshake_failed', 'could not open pair.ack; the pairing transport must be discarded')
      }
      const ack = parsePairAck(plain)
      if (!ack) throw new PairError('ack_invalid', 'the first message after pairing is not a valid pair.ack')
      if (!myId || ack.peer_id !== myId) throw new PairError('ack_invalid', 'pair.ack peer_id does not match this device')
      if (ack.node_id !== nodeId) throw new PairError('ack_invalid', 'pair.ack node_id does not match pair_done')
      if (ack.fingerprint !== fingerprint) throw new PairError('ack_invalid', 'pair.ack fingerprint does not match the handshake key')
      return ack
    }
  }

  private kdf(crypto: FullCrypto): Kdf {
    return (this.deps.kdf ?? inlineKdf)(crypto)
  }

  cancelPairing(): void {
    this.pairMailbox?.close()
  }

  // ---- 账号内接入（ADR-36）：本设备是 Noise initiator ----

  /**
   * 对账号名下的一台 daemon 发起接入（不用短码）。本设备已经登录账号：没有 device token 时就是 hub 的临时连接
   * （升级请求自动带登录 cookie），已经是设备时直接用现在的连接。
   *
   * 流程见 `./enroll.ts`；握手成功、`pair_done` 之后的收尾和 `pair()` 是同一段代码（`finishPairing`）：
   * 校验 `pair.ack`、核对已有节点的公钥、全部通过才落盘。同一时刻只能有一个配对或接入。
   * 失败抛 `EnrollError`；用户取消（`cancelEnroll()`）是 `code = 'cancelled'`。
   */
  async enroll(req: EnrollRequest, hooks: EnrollHooks): Promise<PairResult> {
    if (this.pairing) throw new EnrollError('cancelled', 'another pairing or enrollment is in progress')
    if (!this.started || !this.identity || !this.crypto || !this.keypair) throw new EnrollError('no_identity')
    const crypto = this.crypto
    const keypair = this.keypair
    this.pairing = true
    const run = new EnrollRun()
    this.enrollRun = run
    let mb: Mailbox<PairEvent> | null = null
    let outcomeTransport: Transport | null = null
    let finished = false
    try {
      hooks.stage('connecting')
      // 设备被吊销后 token 已清掉：以临时连接重新上线才能接入
      if ((this.hubMachine.halt || this.suspended) && !this.ws) this.takeOver()
      // 设备名在 Auth 里带给 hub：改了名要重新认证一次
      if (req.deviceName && req.deviceName !== this.identity.device_name) {
        await this.setDeviceName(req.deviceName)
        if (this.ws) this.forceReconnect()
      }
      this.connect()
      await this.waitAuthed(15_000, () => run.isCancelled)
      if (run.isCancelled) throw new EnrollError('cancelled')

      mb = new Mailbox<PairEvent>()
      this.pairMailbox = mb
      this.pairPeer = req.node
      const params: EnrollParams = {
        node: req.node,
        method: req.method,
        approval: req.approval ?? false,
        hint: { name: req.deviceName || this.identity.device_name, kind: 'web', platform: 'browser' },
        ...(req.password !== undefined ? { password: req.password } : {}),
      }
      const outcome = await runInitiator(
        {
          crypto,
          kdf: this.kdf(crypto),
          keypair,
          mailbox: mb,
          clientInfo: () => this.clientInfo(),
          sendControl: (msg) => this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl(msg))),
          sendHandshake: (to, body) => this.rawSend(makeEnvelope(this.deviceId ?? '', to, 'handshake', ++this.seq, body)),
          yieldToPaint: () => (this.deps.yieldToPaint ?? nextPaint)(),
          now: () => Date.now(),
        },
        params,
        hooks,
        run,
      )
      outcomeTransport = outcome.transport
      // hub 在 pair_done 里报的对端必须就是我们要接入的那台：对不上说明 hub 在撒谎（pair.ack 也会挡住，这里早一步）
      if (outcome.done.peer !== req.node) throw new EnrollError('ack_invalid', 'pair_done is for a different node')
      const result = await this.finishPairing(mb, outcome.done, outcome.transport, outcome.remote, parseNodeHello(outcome.helloPayload).name, (stage) => hooks.stage(stage === 'verifying' ? 'finishing' : 'done'))
      finished = true
      return result
    } catch (e) {
      throw this.toEnrollError(e, run)
    } finally {
      outcomeTransport?.free()
      // 会话还在 hub 上（我们放弃 / 校验失败 / 超时）：告诉 hub 和 daemon，别让它占着名额到过期。hub 自己结束的不用发
      if (!finished && run.enrollId && !run.hubEnded) {
        this.staleEnrollIds.push(run.enrollId)
        if (this.staleEnrollIds.length > 16) this.staleEnrollIds.shift()
        this.rawSend(makeEnvelope('', '', 'control', ++this.seq, encodeControl({ type: 'enroll_cancel', enroll_id: run.enrollId })))
      }
      this.pairing = false
      this.pairPeer = null
      this.pairDonePeer = null
      mb?.close()
      if (mb && this.pairMailbox === mb) this.pairMailbox = null
      if (this.enrollRun === run) this.enrollRun = null
      this.updateHubDemand()
    }
  }

  /** 放弃进行中的接入（离开页面、切换入口）：`enroll()` 以 `cancelled` 结束，并向 hub 发 `enroll_cancel`。没有进行中的接入时什么都不做。 */
  cancelEnroll(): void {
    const run = this.enrollRun
    if (!run) return
    run.cancel()
    this.pairMailbox?.close()
  }

  private toEnrollError(e: unknown, run: EnrollRun): unknown {
    if (e instanceof EnrollError) return e
    if (e instanceof PairError) return new EnrollError(e.code, e.message, {}, { cause: e })
    if (e instanceof MailboxTimeout) return new EnrollError('timeout')
    if (e instanceof MailboxClosed) return run.isCancelled ? new EnrollError('cancelled') : new EnrollError('hub_unavailable')
    return e
  }

  private async expect(mb: Mailbox<PairEvent>, types: string[], timeoutMs: number): Promise<PairEvent> {
    try {
      return await mb.next(types, timeoutMs)
    } catch (e) {
      if (e instanceof MailboxTimeout) throw new PairError('timeout')
      if (e instanceof MailboxClosed) throw new PairError('hub_unavailable')
      throw e
    }
  }

  /** 配对阶段的 handshake 信封：绕过 canSend 的 nonce 约束，直接发。 */
  private sendRaw(to: string, kind: Envelope['kind'], body: Uint8Array): void {
    const ok = this.rawSend(makeEnvelope(this.deviceId ?? '', to, kind, ++this.seq, body))
    if (!ok) throw new PairError('hub_unavailable')
  }

  private waitAuthed(timeoutMs: number, aborted?: () => boolean): Promise<void> {
    if (this.hubMachine.phase === 'hub_authed' && this.ws?.readyState === WS_OPEN && this.wsAuthName === this.identity?.device_name) return Promise.resolve()
    return new Promise<void>((resolve, reject) => {
      const t0 = Date.now()
      const tick = (): void => {
        if (this.hubMachine.phase === 'hub_authed' && this.ws?.readyState === WS_OPEN && this.wsAuthName === this.identity?.device_name) return resolve()
        if (aborted?.()) return reject(new PairError('cancelled'))
        if (this.hubMachine.halt) return reject(new PairError('hub_unavailable', `hub halted: ${this.hubMachine.halt}`))
        if (Date.now() - t0 > timeoutMs) return reject(new PairError('hub_unavailable', 'hub connection timed out'))
        setTimeout(tick, 100)
      }
      tick()
    })
  }
}
