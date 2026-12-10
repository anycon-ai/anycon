// 登录后启动传输层，并把它的回调接到各个 store / 同步逻辑上。
import { useDrafts as useTodoDrafts } from '@/features/todos/drafts'
import * as db from '@/db'
import { inboxNowCountFromStores, subscribeInbox } from '@/features/inbox/model'
import { reloadRuleSync } from '@/features/rules/groupSync'
import { hydrateTodos } from '@/features/todos/service'
import { handleNotification } from '@/features/sync/notifications'
import { hydrateNodeSessions, syncNode } from '@/features/sync/syncNode'
import { showSystemNotification } from '@/features/sync/systemNotify'
import { getClient } from '@/transport/instance'
import { resetDrafts, useDrafts } from '@/stores/drafts'
import { useHub } from '@/stores/hub'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import i18n from '@/i18n'
import { setTitleCount } from '@/lib/pageTitle'
import { createBackgroundWatcher, type BackgroundWatcher } from './backgroundIdle'
import { watchForWipe } from './tabSync'

let booting: Promise<void> | null = null
let currentAccount: string | null = null
let unsubBadge: (() => void) | null = null
/** 上一次写进标题和角标的计数。 */
let badgeCount = 0
/** 页面在后台满 30 秒就断开 hub 连接（`./backgroundIdle.ts`）。 */
const background: BackgroundWatcher = createBackgroundWatcher({
  client: getClient,
  visibility: () => document.visibilityState,
  setTimer: (fn, ms) => setTimeout(fn, ms),
  clearTimer: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
})

/** 「待处理」里「现在」段的条数（`inboxNowCountFromStores`）→ 标签页标题前缀（页面名另由 `DocumentTitle` 写）+ PWA 图标角标（支持的平台上）。 */
export function updateBadge(count: number): void {
  setTitleCount(count)
  const nav = navigator as Navigator & { setAppBadge?: (n?: number) => Promise<void>; clearAppBadge?: () => Promise<void> }
  // 角标 API 在很多环境里直接 reject（没装成 PWA 等），不影响功能
  if (count > 0) void nav.setAppBadge?.(count).catch((e: unknown) => console.debug('anycon: setAppBadge unavailable', e))
  else void nav.clearAppBadge?.().catch((e: unknown) => console.debug('anycon: clearAppBadge unavailable', e))
}

let wipedElsewhere = false
let stopWatching: (() => void) | null = null

/**
 * 另一个标签页清空了本地数据（「退出并移除本设备」）：这个标签页不能再写 IndexedDB——否则会把刚删掉的库
 * （连同私钥 / token）又建出来。先禁用库、停传输层和草稿定时器，再整页跳到登录页（丢掉内存里的一切）。
 */
export function handleWipedElsewhere(goToLogin: () => void = () => location.replace('/login')): void {
  if (wipedElsewhere) return
  wipedElsewhere = true
  db.disableDb()
  stopTransport()
  resetDrafts()
  // 没存的清单编辑也放掉：本地库已经被清了，整页马上跳走，卸载时的确认框问的是够不着的文字
  useTodoDrafts.setState({ drafts: {} })
  goToLogin()
}

export function startTransport(accountId: string): Promise<void> {
  if (booting && currentAccount === accountId) return booting
  currentAccount = accountId
  if (!stopWatching) {
    stopWatching = watchForWipe(() => handleWipedElsewhere())
    db.setBlockedHandler(() => handleWipedElsewhere())
  }
  const client = getClient()
  client.setSink({
    nodeInfo: (id) => useNodes.getState().byId[id]?.info,
    hub: (s) => useHub.getState().setSnapshot(s),
    node: (s) => useNodes.getState().setConn(s.nodeId, s.conn, s.direct, s.directEnabled, s.directStatus),
    nodesLoaded: (nodes) => {
      useNodes.getState().hydrate(nodes)
      for (const n of nodes) void hydrateNodeSessions(n.node_id)
      void reloadRuleSync().catch((e: unknown) => console.warn('anycon: could not load rule sync queue', e))
      void hydrateTodos(nodes.map((n) => n.node_id))
    },
    nodeAdded: (rec) => useNodes.getState().add(rec),
    nodeReady: (id) => void syncNode(id),
    notification: (id, method, params) => handleNotification(id, method, params),
    // 页面在后台时，明文的 notify 信封变成系统通知（页面在前台由 toast / 横幅负责；hub 只给没有在线连接的设备推 Web Push）
    notify: (id, body) => void showSystemNotification(id, body).catch((e: unknown) => console.warn('anycon: could not show a system notification', e)),
    directDisabled: () => toast.info(i18n.t('direct.disabledByNode')),
    quota: (q) => useHub.getState().setQuota(q ?? null),
    // hub 丢了我们发的东西：「发错了」的信号，每秒最多一条。too_large = 我们没分片（bug）；not_paired = 配对关系不对
    dropped: (reason, nodeId) => {
      if (reason === 'too_large') toast.error(i18n.t('errors.dropped.too_large'))
      else if (reason === 'not_paired') toast.error(i18n.t('errors.dropped.not_paired', { node: (nodeId && useNodes.getState().byId[nodeId]?.name) || i18n.t('errors.dropped.thisNode') }))
    },
  })
  booting = (async () => {
    await client.start(accountId)
    void useDrafts.getState().loadAll() // 横幅里的「N 条未发送」要算上没打开过的会话
    useHub.getState().setStarted(true)
    document.addEventListener('visibilitychange', onVisibility)
    window.addEventListener('online', onOnline)
    background.arm() // 在后台标签页里打开的页面也算
    unsubBadge?.()
    // 数字和导航项是同一份模型（`features/inbox/model.ts`）：只在它的输入变了或定时器到了才重算
    const refreshBadge = (): void => {
      const count = inboxNowCountFromStores()
      if (count === badgeCount) return
      badgeCount = count
      updateBadge(count)
    }
    const unsubModel = subscribeInbox(refreshBadge)
    refreshBadge()
    unsubBadge = unsubModel
  })().catch((e: unknown) => {
    booting = null
    throw e
  })
  return booting
}

function onVisibility(): void {
  background.onVisibilityChange()
}

/** 浏览器的网络回来了（出隧道、Wi-Fi 切蜂窝）：断了的连接不等退避马上重连，还连着的探一下（`AnyconClient.onOnline`）。 */
function onOnline(): void {
  void getClient().onOnline()
}

export function stopTransport(): void {
  document.removeEventListener('visibilitychange', onVisibility)
  window.removeEventListener('online', onOnline)
  background.dispose()
  unsubBadge?.()
  unsubBadge = null
  badgeCount = 0
  updateBadge(0)
  getClient().stop()
  booting = null
  currentAccount = null
  useHub.getState().setStarted(false)
}
