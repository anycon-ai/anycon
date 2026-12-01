// 连接图（`ConnectionDiagram`）的纯逻辑：每个画面显示哪些部件，配对进度怎么一步步推进（spec/web.md § 4.2.1）。
import type { PairPhase } from '@/features/pairing/usePairing'

/** 图上的部件。每个部件出现时各自播一次入场动画，留在图上时不重播。 */
export type Part =
  | 'led' // 电脑的指示灯亮着
  | 'preview' // 静止时的结果图：一条虚线通道
  | 'linkA' // 电脑 → hub 的出站连接
  | 'linkB' // 浏览器 → hub 的连接
  | 'code' // 电脑下方的短码
  | 'codeArc' // 短码从电脑抄到浏览器，绕开 hub
  | 'codeIn' // 浏览器里输入的短码
  | 'keyA' // 电脑这边派生出的密钥
  | 'keyB' // 浏览器这边派生出的密钥
  | 'pulseA' // 电脑把 match_id 交给 hub
  | 'pulseB' // 浏览器把 match_id 交给 hub
  | 'hubHit' // hub 撮合成功时闪一下
  | 'handshake' // 握手的三条消息
  | 'confirm' // 浏览器校验 pair.ack 通过
  | 'tunnel' // 端到端加密的通道，从 hub 后面穿过
  | 'card' // 浏览器里的一张审批卡片
  | 'packets' // 通道里走的数据包
  | 'meta' // hub 旁边只有元数据
  | 'error' // 配对失败：虚线、停住

/** 配对进度对应的画面。`verifying`（校验 pair.ack）和 `confirming` 画成同一个。 */
export type PairView = 'idle' | 'connecting' | 'deriving' | 'matching' | 'handshaking' | 'confirming' | 'done' | 'error'

/** 「它是怎么保证安全的？」里的五幕。 */
export type Scene = 'install' | 'code' | 'derive' | 'handshake' | 'use'
export const SCENES: readonly Scene[] = ['install', 'code', 'derive', 'handshake', 'use']

export type DiagramView = PairView | Scene

const PARTS: Record<DiagramView, readonly Part[]> = {
  idle: ['led', 'preview', 'card'],
  connecting: ['led', 'linkA', 'linkB'],
  deriving: ['led', 'linkA', 'linkB', 'keyA', 'keyB'],
  matching: ['led', 'linkA', 'linkB', 'keyA', 'keyB', 'pulseB', 'hubHit'],
  handshaking: ['led', 'linkA', 'linkB', 'keyA', 'keyB', 'handshake'],
  confirming: ['led', 'linkA', 'linkB', 'keyA', 'keyB', 'confirm'],
  done: ['led', 'keyA', 'keyB', 'tunnel', 'confirm', 'card'],
  error: ['led', 'error'],
  install: ['led', 'linkA'],
  code: ['led', 'linkA', 'code'],
  derive: ['led', 'linkA', 'linkB', 'code', 'codeArc', 'codeIn', 'keyA', 'keyB', 'pulseA', 'pulseB', 'hubHit'],
  handshake: ['led', 'linkA', 'linkB', 'keyA', 'keyB', 'handshake', 'tunnel'],
  use: ['led', 'keyA', 'keyB', 'tunnel', 'packets', 'meta', 'card'],
}

/** 同一幕里先后出场的部件：入场动画的延迟（ms）。没写的是 0。 */
const DELAYS: Partial<Record<DiagramView, Partial<Record<Part, number>>>> = {
  matching: { hubHit: 350 },
  derive: { codeIn: 500, keyA: 700, keyB: 700, pulseA: 1000, pulseB: 1000, hubHit: 1600 },
  handshake: { tunnel: 1250 },
  use: { card: 1100, meta: 400 },
}

export function partsOf(view: DiagramView): ReadonlySet<Part> {
  return new Set(PARTS[view])
}

export function delayOf(view: DiagramView, part: Part): number {
  return DELAYS[view]?.[part] ?? 0
}

/** `usePairing` 的阶段 → 画面。 */
export function pairView(phase: PairPhase): PairView {
  return phase === 'verifying' ? 'confirming' : phase
}

/** 配对的画面依次出现的顺序。真实的配对一共 1–3 秒，有的阶段一闪而过，所以图一步一步追上去，每一步至少停留 `DWELL` 毫秒。 */
const ORDER: readonly PairView[] = ['connecting', 'deriving', 'matching', 'handshaking', 'confirming', 'done']

/** 每个画面至少停留多久（ms）。握手要放完三条消息（3 × 380ms）。 */
export const DWELL: Record<PairView, number> = { idle: 0, connecting: 300, deriving: 350, matching: 700, handshaking: 1150, confirming: 400, done: 0, error: 0 }

/**
 * 从正在显示的画面往目标走一步。`idle` 和 `error` 直接跳过去（重新开始、失败都不用等动画）；
 * 目标在后面就走到下一个；目标在前面（重新配对）也直接跳过去。
 */
export function nextView(shown: PairView, target: PairView): PairView {
  if (shown === target || target === 'idle' || target === 'error') return target
  const from = ORDER.indexOf(shown)
  const to = ORDER.indexOf(target)
  if (from < 0) return ORDER[0]!
  if (from > to) return target
  return ORDER[from + 1]!
}
