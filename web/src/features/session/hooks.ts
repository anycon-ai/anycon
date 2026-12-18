import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, PermissionRespondParams, SessionSettings, SessionStatus } from '@/protocol'
import { describeError, isDangerousModeRejection } from '@/lib/errors'
import { useHub } from '@/stores/hub'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import { applyUpdate, buildSettingsUpdate, isEmptyUpdate, mergeUpdates, pendingFields, selectionFromSettings, selectionKey, type SettingsField, type SettingsUpdate, type Selection } from '@/features/settings/resolve'
import { RpcCallError } from '@/transport/rpcClient'
import { beginAnswer, endAnswer, useInflight } from './inflight'
import { respondPermission, setSessionSettings } from './actions'
import type { SettledReason } from './ui/PermissionCard'

const NO_PENDING: ReadonlySet<SettingsField> = new Set()

interface AcknowledgedSettings {
  update: SettingsUpdate
  baseSettings: SessionSettings | null | undefined
}

/** 保留 daemon 回复相对 view 的差异，直到 view 已包含它，或首次收到新的设置；不能保留被 daemon 调整掉的请求值。 */
function retainAcknowledged(acknowledged: AcknowledgedSettings | null, current: Selection | null, baseSettings: SessionSettings | null | undefined): SettingsUpdate | null {
  if (!acknowledged || baseSettings !== acknowledged.baseSettings) return null
  return current && isEmptyUpdate(buildSettingsUpdate(current, applyUpdate(current, acknowledged.update))) ? null : acknowledged.update
}

export const RUNNING_STATES: readonly SessionStatus[] = ['running', 'starting', 'waiting_permission', 'queued']
export const isRunning = (s: SessionStatus | null | undefined): boolean => !!s && RUNNING_STATES.includes(s)

/** 把 device id 翻成显示名：本机 → 「你」，daemon 自己（`by_device: "daemon"`，如目录变了自动拒绝、超时、取消）→ 「anycon」，其余查 node.devices，查不到用短 id。 */
export function useDeviceLabel(nodeId: string | undefined): (deviceId: string) => string {
  const { t } = useTranslation()
  const self = useHub((s) => s.snapshot.deviceId)
  const devices = useNodes((s) => (nodeId ? s.byId[nodeId]?.devices : undefined))
  return useCallback(
    (id: string) => {
      if (self && id === self) return t('permission.you')
      if (id === 'daemon') return t('permission.anycon')
      return devices?.find((d) => d.device_id === id)?.name ?? id.slice(0, 8)
    },
    [self, devices, t],
  )
}

/**
 * 已有会话的模型 / 思考 / 模式控件的取值与修改（spec/web.md § 5.3）：
 * 空闲时立即显示并发送 `session.set_settings`，失败时退回服务端值；运行中先排队，本轮结束后应用。
 * 上一次 `set_settings` 还在途中时的新改动也排队（合并进同一个待应用的更新），等它返回再发——不能丢。
 */
export function useSessionSettings(opts: { nodeId: string; sessionId: string; agent: AgentInfo | undefined; running: boolean; baseSettings: SessionSettings | null | undefined; offline: boolean }) {
  const { t } = useTranslation()
  const { nodeId, sessionId, agent, running, baseSettings, offline } = opts
  const [queued, setQueued] = useState<SettingsUpdate | null>(null)
  const setLastUsed = usePrefs((s) => s.setLastUsed)
  /** ref 拦住同一个 tick 里的并发请求；state 保存发送中的更新，回复后转交 acknowledged，队列不必等实时事件。 */
  const applying = useRef(false)
  const [inFlight, setInFlight] = useState<SettingsUpdate | null>(null)
  const [acknowledged, setAcknowledged] = useState<AcknowledgedSettings | null>(null)
  const latestBase = useRef(baseSettings)
  useLayoutEffect(() => { latestBase.current = baseSettings }, [baseSettings])

  const current = useMemo<Selection | null>(() => (agent ? selectionFromSettings(agent, baseSettings) : null), [agent, baseSettings])
  const retained = useMemo(() => retainAcknowledged(acknowledged, current, baseSettings), [acknowledged, current, baseSettings])
  const applied = useMemo<Selection | null>(() => {
    const accepted = current && retained ? applyUpdate(current, retained) : current
    return accepted && inFlight ? applyUpdate(accepted, inFlight) : accepted
  }, [current, retained, inFlight])
  useEffect(() => {
    if (acknowledged && !retained) setAcknowledged(null)
  }, [acknowledged, retained])
  const shown = useMemo<Selection | null>(() => (applied && queued ? applyUpdate(applied, queued) : applied), [applied, queued])
  // 只有在途更新之后还排着的改动变浅；已经发出的更新照常显示
  const pending = useMemo(() => (applied && shown && queued ? pendingFields(applied, shown) : NO_PENDING), [applied, shown, queued])

  const apply = useCallback(
    async (update: SettingsUpdate): Promise<void> => {
      if (applying.current) {
        // 上一个还没返回：排到它后面，不要丢
        setQueued((q) => mergeUpdates(q, update))
        return
      }
      applying.current = true
      setInFlight(update)
      try {
        const settings = await setSessionSettings(nodeId, sessionId, update)
        // open view 的事件可能先于回复，也可能仍在缓冲里；只保留回复相对当前 view 的差异，包含 daemon 调整和默认值。
        const baseAtReply = latestBase.current
        const currentAtReply = agent ? selectionFromSettings(agent, baseAtReply) : null
        const confirmed = agent && currentAtReply ? buildSettingsUpdate(currentAtReply, selectionFromSettings(agent, settings)) : null
        setAcknowledged(confirmed && !isEmptyUpdate(confirmed) ? { update: confirmed, baseSettings: baseAtReply } : null)
      } catch (e) {
        const dangerous = !!update.settings.mode && (agent?.modes ?? []).some((m) => m.id === update.settings.mode && m.risk === 'dangerous')
        if (isDangerousModeRejection(e, dangerous)) useNodes.getState().patch(nodeId, { dangerousForbidden: true })
        toast.error(describeError(e, t))
      } finally {
        applying.current = false
        // 成功时已转交 acknowledged，失败时直接恢复已有值；队列只等待请求结束，不等待实时事件。
        setInFlight(null)
      }
    },
    [nodeId, sessionId, agent, t],
  )

  // 本轮结束后、上一次 set_settings 返回后，应用排队中的改动
  useEffect(() => {
    if (running || !queued || offline || inFlight) return
    const patch = queued
    setQueued(null)
    void apply(patch)
  }, [running, queued, offline, inFlight, apply])

  const onChange = useCallback(
    (next: Selection, info?: { thinkingAdjusted?: boolean }) => {
      if (!agent || !shown) return
      const update = buildSettingsUpdate(shown, next)
      if (isEmptyUpdate(update)) return
      setLastUsed(selectionKey(nodeId, agent.id), { model: next.model, thinking: next.thinking, mode: next.mode, options: next.options })
      if (info?.thinkingAdjusted && next.thinking) toast.info(t('options.thinkingAdjusted', { value: next.thinking }))
      if (running || offline || applying.current) setQueued((q) => mergeUpdates(q, update))
      else void apply(update)
    },
    [agent, shown, nodeId, running, offline, apply, setLastUsed, t],
  )

  return { selection: shown, onChange, queued: queued !== null, pending }
}

/** 订阅某个会话的摘要 + 打开状态。 */
export function useSessionData(sessionId: string) {
  const summary = useSessions((s) => s.list[sessionId])
  const open = useSessions((s) => s.open[sessionId])
  return { summary, open }
}

/**
 * 答复权限请求（会话页和「待处理」页共用，所以两处的卡片行为一致）：同一个请求已经在答复时第二次答复直接丢掉（`inflight.ts`，
 * 和 ⌘⇧A / ⌘⇧D 共用）；daemon 回 `not_found` 的请求定格成说明（`settled`：目录变了 / 请求已不存在，不再给按钮、不重试），失败弹 toast。
 */
export function useRespondPermission(nodeId: string | undefined, opts: { handledHere?: boolean } = {}): {
  /** `onAnswered`：答复真的成功了（不是目录变了 / 请求已不存在 / 已被别处答复）才调用（「以后都这样」）。 */
  respond: (params: PermissionRespondParams, onAnswered?: () => void) => void
  responding: ReadonlySet<string>
  settled: ReadonlyMap<string, SettledReason>
} {
  const { t } = useTranslation()
  const handledHere = !!opts.handledHere
  const responding = useInflight((s) => s.ids)
  // 原因是目录变了（`folder_changed`）时随后会来 permission_resolved（by_device: daemon），卡片换成「已被 anycon 自动拒绝」；
  // 别的 not_found（`gone`：请求已不存在）就停在说明上
  const [settled, setSettled] = useState<ReadonlyMap<string, SettledReason>>(new Map())
  const respond = useCallback(
    (params: PermissionRespondParams, onAnswered?: () => void) => {
      if (!nodeId || !beginAnswer(params.request_id, handledHere)) return
      let ok = false
      respondPermission(nodeId, params)
        .then((outcome) => {
          ok = true
          if (outcome === 'answered') {
            onAnswered?.()
            return
          }
          const reason: SettledReason = outcome === 'denied_folder_changed' ? 'folder_changed' : 'gone'
          setSettled((s) => new Map(s).set(params.request_id, reason))
          toast.info(t(outcome === 'denied_folder_changed' ? 'permission.deniedFolderChanged' : 'permission.requestGone'))
        })
        .catch((e: unknown) => {
          if (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'already_resolved') {
            ok = true
            toast.info(t('permission.alreadyResolved'))
          } else toast.error(describeError(e, t))
        })
        .finally(() => endAnswer(params.request_id, ok))
    },
    [nodeId, t, handledHere],
  )
  return { respond, responding, settled }
}
