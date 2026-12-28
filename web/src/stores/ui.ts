import { create } from 'zustand'

export type ToastKind = 'info' | 'success' | 'error'
export interface ToastAction {
  label: string
  run: () => void
}
export interface Toast {
  id: number
  kind: ToastKind
  text: string
  /** 可选的一个动作按钮（比如安全提醒里的「查看」）。 */
  action?: ToastAction
}

interface UiState {
  toasts: Toast[]
  /** 新版 service worker 已就绪，等用户点刷新（横幅里排最后）。 */
  updateReady: boolean
  applyUpdate: (() => void) | null
  /** 点了刷新之后到哪一步：还没点、正在换、换得慢（浏览器在等旧版本收尾，`app/swUpdate.ts`）。 */
  updatePhase: 'ready' | 'applying' | 'slow'
  rightDrawerOpen: boolean
  /** 手机（< 768px）上的左侧抽屉：顶栏的菜单按钮打开，里面是和桌面一样的左栏。 */
  leftDrawerOpen: boolean
  setLeftDrawer: (v: boolean) => void
  /** 命令面板（⌘K）：左栏（手机上是抽屉）的搜索按钮和快捷键共用一个。 */
  paletteOpen: boolean
  setPalette: (v: boolean) => void
  /** 「待处理」页正显示着从通知点进来的那条请求：升级说明先不弹，免得盖住它。 */
  deferHomeNotice: boolean
  setDeferHomeNotice: (v: boolean) => void
  /** 最近一次在「会话」里（`/n/:node…`，不含节点设置）打开的位置：`G` 然后 `S` 回到这里。只在内存里。 */
  lastSessionsPath: string | null
  setLastSessionsPath: (path: string) => void
  /** 写 IndexedDB 失败过（草稿 / 缓存可能丢）：状态栏提示，用户可以关掉。 */
  storageError: boolean
  setStorageError: (v: boolean) => void
  push: (kind: ToastKind, text: string, action?: ToastAction, durationMs?: number) => void
  dismiss: (id: number) => void
  /** 提示条的计时暂停 / 继续：指针停在提示条上、焦点在里面、页面不可见时暂停（`Toaster` 调）。 */
  setToastsPaused: (paused: boolean) => void
  setUpdateReady: (apply: (() => void) | null) => void
  setUpdatePhase: (phase: UiState['updatePhase']) => void
  setRightDrawer: (v: boolean) => void
}

let nextId = 1

/** 提示条留多久（毫秒）。带动作的（撤销、查看）要给人时间读完再去点，所以更久。 */
export const TOAST_MS = { plain: 5000, error: 8000, action: 10_000 } as const
/** 暂停之后继续时至少再留这么久：指针刚移开就消失，看起来像是被移开的动作关掉的。 */
export const TOAST_RESUME_MIN_MS = 1500
/** 同时最多显示几条（新的进来时挤掉最早的）。 */
const TOAST_MAX = 4

/** 每条提示条的计时：暂停时记下剩余时间，继续时从剩余时间接着算。不放进 state，计时的变化不需要重渲染。 */
interface ToastTimer {
  remaining: number
  startedAt: number
  handle: ReturnType<typeof setTimeout> | null
}
const timers = new Map<number, ToastTimer>()
let toastsPaused = false

function startTimer(id: number, timer: ToastTimer): void {
  timer.startedAt = Date.now()
  timer.handle = setTimeout(() => {
    timers.delete(id)
    useUi.getState().dismiss(id)
  }, timer.remaining)
}

function clearTimer(id: number): void {
  const timer = timers.get(id)
  if (timer?.handle) clearTimeout(timer.handle)
  timers.delete(id)
}

export const useUi = create<UiState>()((set, get) => ({
  toasts: [],
  updateReady: false,
  applyUpdate: null,
  updatePhase: 'ready',
  rightDrawerOpen: false,
  leftDrawerOpen: false,
  setLeftDrawer: (leftDrawerOpen) => set({ leftDrawerOpen }),
  paletteOpen: false,
  setPalette: (paletteOpen) => set({ paletteOpen }),
  deferHomeNotice: false,
  setDeferHomeNotice: (deferHomeNotice) => set({ deferHomeNotice }),
  lastSessionsPath: null,
  setLastSessionsPath: (lastSessionsPath) => set({ lastSessionsPath }),
  storageError: false,
  setStorageError: (storageError) => set({ storageError }),
  push: (kind, text, action, durationMs) => {
    const remaining = durationMs ?? (action ? TOAST_MS.action : kind === 'error' ? TOAST_MS.error : TOAST_MS.plain)
    // 同样的提示（同类、同文案、都没有动作）已经在显示：先撤掉旧的再用新 id 推新的——不叠第二条，
    // 而新节点会让读屏软件把重复的提示再播报一遍
    const same = action ? undefined : get().toasts.find((t) => t.kind === kind && t.text === text && !t.action)
    if (same) get().dismiss(same.id)
    const id = nextId++
    const kept = get().toasts.slice(-(TOAST_MAX - 1))
    for (const t of get().toasts) if (!kept.includes(t)) clearTimer(t.id)
    const timer: ToastTimer = { remaining, startedAt: 0, handle: null }
    timers.set(id, timer)
    // 暂停期间进来的先不计时，继续时再开始
    if (!toastsPaused) startTimer(id, timer)
    set({ toasts: [...kept, { id, kind, text, ...(action ? { action } : {}) }] })
  },
  dismiss: (id) => {
    clearTimer(id)
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }))
  },
  setToastsPaused: (paused) => {
    if (paused === toastsPaused) return
    toastsPaused = paused
    const now = Date.now()
    for (const [id, timer] of timers) {
      if (paused) {
        if (timer.handle) clearTimeout(timer.handle)
        timer.handle = null
        timer.remaining = Math.max(0, timer.remaining - (now - timer.startedAt))
      } else {
        timer.remaining = Math.max(timer.remaining, TOAST_RESUME_MIN_MS)
        startTimer(id, timer)
      }
    }
  },
  setUpdateReady: (apply) => set({ updateReady: apply !== null, applyUpdate: apply }),
  setUpdatePhase: (updatePhase) => set({ updatePhase }),
  setRightDrawer: (rightDrawerOpen) => set({ rightDrawerOpen }),
}))

export const toast = {
  info: (t: string, action?: ToastAction, durationMs?: number) => useUi.getState().push('info', t, action, durationMs),
  success: (t: string) => useUi.getState().push('success', t),
  error: (t: string) => useUi.getState().push('error', t),
}
