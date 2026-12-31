// 偏好（localStorage，按浏览器）：外观、Enter 行为、各 (节点, agent) 上次用的选项、右栏开合等。
import { create } from 'zustand'
import { createJSONStorage, persist } from 'zustand/middleware'
import type { Candidate } from '@/features/settings/resolve'
import type { SessionWorkspaceMode } from '@/protocol'
import { isPalette, type Palette } from '@/themes/palettes'

const PREFS_KEY = 'anycon.prefs'

export type ThemePref = 'system' | 'light' | 'dark'
export type LanguagePref = 'auto' | 'en' | 'zh'
export type FontSize = 'sm' | 'md' | 'lg'
export type ThinkingDisplay = 'collapsed' | 'expanded' | 'hidden'
/** 对话里连续的思考和工具步骤：grouped 收成一行摘要（docs/spec/web.md § 4.6「连续步骤」）；all 一行一行全部显示。 */
export type ToolStepsDisplay = 'grouped' | 'all'
/** auto：桌面 Enter 发送，手机 Enter 换行；send：总是 Enter 发送；newline：总是 Enter 换行（⌘/Ctrl+Enter 发送）。 */
export type EnterBehavior = 'auto' | 'send' | 'newline'
export type ProjectView = 'cards' | 'list'

/** 宽屏左栏宽度（px）的范围和默认值。 */
export const SIDEBAR_MIN = 200
export const SIDEBAR_MAX = 480
export const SIDEBAR_DEFAULT = 260

/** 夹到允许的范围；localStorage 里的坏值（非数字）回到默认。 */
export function clampSidebarWidth(w: number): number {
  if (!Number.isFinite(w)) return SIDEBAR_DEFAULT
  return Math.round(Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, w)))
}

export interface PrefsState {
  theme: ThemePref
  palette: Palette
  language: LanguagePref
  fontSize: FontSize
  compact: boolean
  /** 禁止页面缩放（只在 iOS / Android 上起作用，见 lib/zoom.ts）。默认关，保持系统行为。 */
  blockZoom: boolean
  thinkingDisplay: ThinkingDisplay
  toolSteps: ToolStepsDisplay
  /** 看着的 turn 正常完成时响一声（WebAudio 合成，见 features/session/feedback.ts）。默认关。 */
  turnSound: boolean
  /** 看着的 turn 正常完成时短震一下（只在 Android 上提供）。默认关。 */
  turnVibrate: boolean
  enterBehavior: EnterBehavior
  /**
   * 单字符快捷键（`C`、`G` 序列、`[` / `]`、`J` / `K`、`E` / `X`）是否生效。默认开；用语音输入或容易误按的人可以在外观设置里关掉
   * （WCAG 2.1.4）。带 ⌘ / Ctrl 的组合键、Enter、Esc 不受影响（spec/web.md § 9）。
   */
  singleKeyShortcuts: boolean
  projectView: ProjectView
  /** 文件浏览（`/n/:node/files`）是否显示以 `.` 开头的文件和目录。 */
  filesShowHidden: boolean
  infoPanelOpen: boolean
  /** 信息面板里收起的卡片（卡片的 key，如 `session`、`agents`），所有会话共用。 */
  infoCollapsed: string[]
  /** Twin 页上收起的节点卡片（节点 id）；默认都展开。 */
  twinCollapsed: string[]
  /** 节点设置 → Agent 页上收起的 agent 卡片（`${nodeId}:${agentId}`）；默认都展开。 */
  agentCollapsed: string[]
  /** 宽屏左栏是否展开（手机上左栏是抽屉，不受影响）。 */
  sidebarOpen: boolean
  /** 宽屏左栏宽度（px），拖动左栏右缘调整。 */
  sidebarWidth: number
  /** 左栏显示哪些节点上的项目（节点 id）；null = 全部节点（之后配对的新节点也在内）。 */
  sidebarNodes: string[] | null
  /**
   * 选中的空间（分组名去掉首尾空白的原文）；null = 没选空间（看 `sidebarNodes`：手点的节点或全部）。选的是「这个空间」这个概念：
   * 它的节点集合跟着节点的分组走。旧版本只存 `sidebarNodes`，那个含义不变，所以不需要迁移：没有这一项就是 null。
   */
  sidebarSpace: string | null
  /** 左栏顶部是否列出进行中的会话（Recent）；默认开，外观设置里可以关。 */
  sidebarRecent: boolean
  /** 左栏只列活跃会话，隐藏重复的「运行中」分组。 */
  sidebarActiveOnly: boolean
  /** 会话标题下方加一行模型和分支。 */
  sidebarDetails: boolean
  /** 左栏项目下面，从清单项派出的会话收成一行「来自清单 N」；默认开，外观设置里可以关（spec/web.md § 3）。 */
  sidebarFoldTodo: boolean
  /** 左栏里收起的项目（`${nodeId}:${project}`）；默认都展开。手机的抽屉每次关上就卸载，不存下来的话再打开又全部展开。 */
  sidebarCollapsed: string[]
  lastNode: string | null
  /** 「记一项」上次记到哪个节点（多个节点支持清单时的缺省，spec/web.md § 4.12.1）。 */
  lastTodoNode: string | null
  /** 每个空间（key = 分组名）里「记一项」上次记到的节点。 */
  lastTodoNodeBySpace: Record<string, string>
  notifyBannerDismissed: boolean
  /**
   * 已经看过（或不需要看）「首页换成待处理」的说明（spec/web.md § 4.11）。第一次启动时 localStorage 里没有任何偏好的是新用户，
   * 没有「原来的首页」可说，直接算看过；已经有偏好、但没有这一项的是升级上来的老用户，显示一次。
   */
  homeNoticeSeen: boolean
  /**
   * 首次向导里一台节点都没有时点了「先进去看看」（spec/web.md § 4.2）：之后打开 `/` 去主界面的零节点首页，不再回到 `/setup`。
   * 按浏览器记；有了节点之后这一项就不起作用了。
   */
  setupSkipped: boolean
  /** key = `${nodeId}:${agentId}` */
  lastUsed: Record<string, Candidate>
  /** key = `${nodeId}:${project}`：这个浏览器在这个项目上次选的工作位置（ADR-34）。 */
  lastWorkspace: Record<string, SessionWorkspaceMode>
  customModels: Record<string, string[]>
  /** key = `${nodeId}:${project}`：这个浏览器上次在这个项目上开始的流程 id（只记 id，不记时间，spec/web.md § 17.1）。 */
  lastFlow: Record<string, string>
  set: (patch: Partial<Omit<PrefsState, 'set' | 'setLastUsed' | 'setLastWorkspace' | 'setLastFlow' | 'addCustomModel' | 'setInfoCollapsed' | 'setTwinCollapsed' | 'setAgentCollapsed' | 'setSidebarCollapsed'>>) => void
  setLastUsed: (key: string, value: Candidate) => void
  setLastWorkspace: (key: string, mode: SessionWorkspaceMode) => void
  setLastFlow: (key: string, flowId: string) => void
  addCustomModel: (key: string, model: string) => void
  setInfoCollapsed: (key: string, collapsed: boolean) => void
  setTwinCollapsed: (nodeId: string, collapsed: boolean) => void
  setAgentCollapsed: (key: string, collapsed: boolean) => void
  setSidebarCollapsed: (key: string, collapsed: boolean) => void
}

/**
 * 按节点记的偏好（键或值里是节点 id、节点上的项目或分组名）的初始值。换账号时整组清掉（`forgetNodePrefs`）：
 * 另一个账号可能配对同一台节点。新增按节点记的字段要加进这里。外观、语言这类和账号、节点无关的偏好不在其中。
 */
function noNodePrefs() {
  return {
    lastNode: null,
    lastTodoNode: null,
    lastTodoNodeBySpace: {},
    lastUsed: {},
    lastWorkspace: {},
    lastFlow: {},
    customModels: {},
    twinCollapsed: [],
    agentCollapsed: [],
    sidebarCollapsed: [],
    sidebarNodes: null,
    sidebarSpace: null,
  } satisfies Partial<PrefsState>
}

/** 读出存着的 `lastFlow`；`{ flowId, at }` 形状（没有随发布版本出去过）只取 id。 */
function flowIds(stored: unknown): Record<string, string> {
  if (typeof stored !== 'object' || stored === null) return {}
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(stored)) {
    const id: unknown = typeof value === 'object' && value !== null ? (value as { flowId?: unknown }).flowId : value
    if (typeof id === 'string') out[key] = id
  }
  return out
}

/** 「记住上次的选择」这类顺手的写入：localStorage 满了会同步抛出，不能让已经成功的动作看起来失败。 */
export function rememberQuietly(write: () => void): void {
  try {
    write()
  } catch (e) {
    console.warn('anycon: could not remember a preference', e)
  }
}

/** 换账号时清掉按节点记的偏好。写不进去时删掉整份偏好，不把上一个账号的记录留在磁盘上。 */
export function forgetNodePrefs(): void {
  try {
    usePrefs.setState(noNodePrefs())
  } catch (e) {
    console.warn('anycon: could not rewrite the preferences; removing them', e)
    try {
      localStorage.removeItem(PREFS_KEY)
    } catch (removeError) {
      console.warn('anycon: could not remove the preferences', removeError)
    }
  }
}

/** 这个浏览器在这次页面加载之前有没有存过偏好（有 = 老用户）。读不了 localStorage 时当作新用户：宁可不打扰。 */
function hadStoredPrefs(): boolean {
  try {
    return localStorage.getItem(PREFS_KEY) !== null
  } catch {
    return false
  }
}

function safeStorage(): Storage {
  // localStorage 在隐私模式 / 被禁用时会抛：退回内存实现，页面照常工作。
  try {
    const k = '__anycon_probe__'
    localStorage.setItem(k, '1')
    localStorage.removeItem(k)
    return localStorage
  } catch (e) {
    console.warn('anycon: localStorage is unavailable; preferences will not be remembered', e)
    const mem = new Map<string, string>()
    try {
      // 写入被禁止但读取仍然可用时，继续用已存的偏好，与首帧一致。
      const stored = localStorage.getItem(PREFS_KEY)
      if (stored !== null) mem.set(PREFS_KEY, stored)
    } catch {
      // 读取也不可用时使用默认偏好。
    }
    return {
      get length() {
        return mem.size
      },
      clear: () => mem.clear(),
      getItem: (k) => mem.get(k) ?? null,
      key: (i) => [...mem.keys()][i] ?? null,
      removeItem: (k) => void mem.delete(k),
      setItem: (k, v) => void mem.set(k, v),
    }
  }
}

export const usePrefs = create<PrefsState>()(
  persist(
    (set) => ({
      theme: 'system',
      palette: 'default',
      language: 'auto',
      fontSize: 'md',
      compact: false,
      blockZoom: false,
      thinkingDisplay: 'collapsed',
      toolSteps: 'grouped',
      turnSound: false,
      turnVibrate: false,
      enterBehavior: 'auto',
      singleKeyShortcuts: true,
      projectView: 'cards',
      filesShowHidden: false,
      infoPanelOpen: true,
      infoCollapsed: [],
      sidebarOpen: true,
      sidebarWidth: SIDEBAR_DEFAULT,
      sidebarRecent: true,
      sidebarActiveOnly: false,
      sidebarDetails: false,
      sidebarFoldTodo: true,
      ...noNodePrefs(),
      notifyBannerDismissed: false,
      homeNoticeSeen: !hadStoredPrefs(),
      setupSkipped: false,
      set: (patch) => set(patch),
      setLastUsed: (key, value) => set((s) => ({ lastUsed: { ...s.lastUsed, [key]: value } })),
      setLastWorkspace: (key, mode) => set((s) => (s.lastWorkspace[key] === mode ? s : { lastWorkspace: { ...s.lastWorkspace, [key]: mode } })),
      setLastFlow: (key, flowId) => set((s) => ({ lastFlow: { ...s.lastFlow, [key]: flowId } })),
      addCustomModel: (key, model) =>
        set((s) => {
          const cur = s.customModels[key] ?? []
          if (cur.includes(model)) return s
          return { customModels: { ...s.customModels, [key]: [model, ...cur].slice(0, 8) } }
        }),
      setInfoCollapsed: (key, collapsed) =>
        set((s) => {
          if (s.infoCollapsed.includes(key) === collapsed) return s
          return { infoCollapsed: collapsed ? [...s.infoCollapsed, key] : s.infoCollapsed.filter((k) => k !== key) }
        }),
      setTwinCollapsed: (nodeId, collapsed) =>
        set((s) => {
          if (s.twinCollapsed.includes(nodeId) === collapsed) return s
          return { twinCollapsed: collapsed ? [...s.twinCollapsed, nodeId] : s.twinCollapsed.filter((k) => k !== nodeId) }
        }),
      setAgentCollapsed: (key, collapsed) =>
        set((s) => {
          if (s.agentCollapsed.includes(key) === collapsed) return s
          return { agentCollapsed: collapsed ? [...s.agentCollapsed, key] : s.agentCollapsed.filter((k) => k !== key) }
        }),
      setSidebarCollapsed: (key, collapsed) =>
        set((s) => {
          if (s.sidebarCollapsed.includes(key) === collapsed) return s
          return { sidebarCollapsed: collapsed ? [...s.sidebarCollapsed, key] : s.sidebarCollapsed.filter((k) => k !== key) }
        }),
    }),
    {
      name: PREFS_KEY,
      version: 1,
      storage: createJSONStorage(safeStorage),
      merge: (stored, current) => {
        const p = stored as Partial<PrefsState> | undefined
        return {
          ...current,
          ...p,
          theme: p?.theme === 'light' || p?.theme === 'dark' ? p.theme : 'system',
          palette: isPalette(p?.palette) ? p.palette : 'default',
          fontSize: p?.fontSize === 'sm' || p?.fontSize === 'lg' ? p.fontSize : 'md',
          compact: p?.compact === true,
          lastFlow: flowIds(p?.lastFlow),
        }
      },
      partialize: (s) => ({
        theme: s.theme,
        palette: s.palette,
        language: s.language,
        fontSize: s.fontSize,
        compact: s.compact,
        blockZoom: s.blockZoom,
        thinkingDisplay: s.thinkingDisplay,
        toolSteps: s.toolSteps,
        turnSound: s.turnSound,
        turnVibrate: s.turnVibrate,
        enterBehavior: s.enterBehavior,
        singleKeyShortcuts: s.singleKeyShortcuts,
        projectView: s.projectView,
        filesShowHidden: s.filesShowHidden,
        infoPanelOpen: s.infoPanelOpen,
        infoCollapsed: s.infoCollapsed,
        twinCollapsed: s.twinCollapsed,
        agentCollapsed: s.agentCollapsed,
        sidebarOpen: s.sidebarOpen,
        sidebarWidth: s.sidebarWidth,
        sidebarNodes: s.sidebarNodes,
        sidebarSpace: s.sidebarSpace,
        sidebarRecent: s.sidebarRecent,
        sidebarActiveOnly: s.sidebarActiveOnly,
        sidebarDetails: s.sidebarDetails,
        sidebarFoldTodo: s.sidebarFoldTodo,
        sidebarCollapsed: s.sidebarCollapsed,
        lastNode: s.lastNode,
        lastTodoNode: s.lastTodoNode,
        lastTodoNodeBySpace: s.lastTodoNodeBySpace,
        notifyBannerDismissed: s.notifyBannerDismissed,
        homeNoticeSeen: s.homeNoticeSeen,
        setupSkipped: s.setupSkipped,
        lastUsed: s.lastUsed,
        lastWorkspace: s.lastWorkspace,
        customModels: s.customModels,
        lastFlow: s.lastFlow,
      }),
    },
  ),
)
