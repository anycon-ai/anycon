import { create } from 'zustand'
import type { Quota } from '@/protocol'
import type { HubSnapshot } from '@/transport/client'

const initial: HubSnapshot = { phase: 'hub_disconnected', halt: null, attempt: 0, retryInMs: null, deviceId: null, paired: false, deviceName: '' }

interface HubState {
  snapshot: HubSnapshot
  quota: Quota | null
  /** 本页是否已经启动过传输层（用于区分「还没开始连」和「断了」）。 */
  started: boolean
  /**
   * 连上过 hub 之后又断开的时刻；没连上过、连着、或页面在后台主动断开时为 null。横幅据此等一小会儿再出现（components/banner.ts）：
   * 失败次数不行，强制重连和回到前台都会把它清零，网络不通时连接又可能一直卡在「正在连」。
   */
  downSince: number | null
  connectedOnce: boolean
  setSnapshot: (s: HubSnapshot) => void
  setQuota: (q: Quota | null) => void
  setStarted: (v: boolean) => void
}

export const useHub = create<HubState>()((set) => ({
  snapshot: initial,
  quota: null,
  started: false,
  downSince: null,
  connectedOnce: false,
  setSnapshot: (snapshot) =>
    set((s) => {
      const up = snapshot.phase === 'hub_authed'
      const connectedOnce = s.connectedOnce || up
      return { snapshot, connectedOnce, downSince: up || !connectedOnce || snapshot.suspended || snapshot.idle ? null : (s.downSince ?? Date.now()) }
    }),
  setQuota: (quota) => set({ quota }),
  setStarted: (started) => set(started ? { started } : { started, connectedOnce: false, downSince: null }),
}))
