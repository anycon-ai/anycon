import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { METHODS, type FlowConfigGetResult, type FlowRun } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { useNodes } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { dispatchRange, limitLevel, remaining, roleShares, type DispatchRange, type LimitLevel, type PlanRoles } from './planEstimate'
import { useLibraries } from './library/store'
import { useMirrorLinks } from './remoteChecks'
import { quotaHints } from './roleAgent'

/** 页面可见时隔多久重读一次节点今天的派发数：跨天和别的运行用掉的量都靠它跟上。 */
export const TODAY_REREAD_MS = 60_000
/** 回到页面时的重读，距上一次请求不到这么久就跳过，来回切窗口不会连着问节点。 */
export const TODAY_FOCUS_THROTTLE_MS = 5_000
/** 提示比它的 `status` 容器晚这么久放进去：读屏只播报已经存在的区域里的变化。 */
const ANNOUNCE_DELAY_MS = 100

/** 节点的流程配置和今天的派发数。重读期间留着上一次的值；离线或读失败时没有值。 */
function useFlowToday(nodeId: string, online: boolean): FlowConfigGetResult | undefined {
  // 节点改了每天的上限（`flow.config_changed`）时重读一次
  const changedCap = useLibraries((s) => s.nodes[nodeId]?.config?.daily_dispatches)
  const [read, setRead] = useState<{ node: string; value: FlowConfigGetResult }>()
  useEffect(() => {
    if (!online) {
      setRead(undefined)
      return
    }
    let live = true
    let latest = 0
    let askedAt = 0
    const load = () => {
      const request = ++latest
      askedAt = Date.now()
      void rpc().request<FlowConfigGetResult>(nodeId, METHODS.FLOW_CONFIG_GET, {}).then(
        (value) => { if (live && request === latest) setRead({ node: nodeId, value }) },
        () => { if (live && request === latest) setRead(undefined) },
      )
    }
    const visible = () => document.visibilityState === 'visible'
    const wake = () => { if (visible() && Date.now() - askedAt >= TODAY_FOCUS_THROTTLE_MS) load() }
    load()
    const timer = setInterval(() => { if (visible()) load() }, TODAY_REREAD_MS)
    document.addEventListener('visibilitychange', wake)
    window.addEventListener('focus', wake)
    return () => {
      live = false
      clearInterval(timer)
      document.removeEventListener('visibilitychange', wake)
      window.removeEventListener('focus', wake)
    }
  }, [nodeId, online, changedCap])
  return online && read?.node === nodeId ? read.value : undefined
}

/**
 * 批准内置模板的计划之前：还要派发几次、这次运行和节点今天各剩几次（docs/spec/web.md § 17.2）。
 * 只提示，不影响批准。`items` 是表单里现在留着的条目数，读不到草稿时为 `undefined`。
 */
export function GateEstimate({ nodeId, run, roles, items }: { nodeId: string; run: FlowRun; roles: PlanRoles; items?: number }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  const config = useFlowToday(nodeId, online)
  const [announce, setAnnounce] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setAnnounce(true), ANNOUNCE_DELAY_MS)
    return () => clearTimeout(timer)
  }, [])

  const range = items === undefined ? undefined : dispatchRange(items)
  const max: number | undefined = run.limits?.max_dispatches
  const runLeft = remaining(max, run.dispatches)
  const cap: number | undefined = config?.config?.daily_dispatches
  const dayLeft = remaining(cap, config?.today?.dispatches)
  const limits = ([['run', limitLevel(range, runLeft)], ['day', limitLevel(range, dayLeft)]] as const)
    .flatMap(([limit, level]) => (level ? [{ limit, level }] : []))

  // 按节点合计批准之后要在那边派发的次数。条目数读不到时只用来找出用到了哪些节点。
  const hosts = new Map<string, DispatchRange>()
  const mirrored = []
  let unknownHost = false
  for (const [role, share] of roleShares(roles, items ?? 1)) {
    const id = run.roles[role]?.agent
    if (id && !id.includes('@')) continue
    const agent = entry?.agents.find((candidate) => candidate.id === id)
    if (!agent?.host) {
      unknownHost = true
      continue
    }
    mirrored.push(agent)
    const before = hosts.get(agent.host.node_id)
    hosts.set(agent.host.node_id, { min: share.min + (before?.min ?? 0), max: share.max + (before?.max ?? 0) })
  }
  const links = useMirrorLinks(nodeId, online && mirrored.length > 0)
  const quota = quotaHints(mirrored, links, 0).map((hint) => {
    const share = items === undefined ? undefined : hosts.get(hint.nodeId)
    const level: LimitLevel | undefined = limitLevel(share, hint.remaining)
    return { ...hint, name: cleanHintText(hint.name) || hint.nodeId, share, level }
  })
  // 有哪个节点剩多少读不到，就补一句它的限额没算在内
  const unknownQuota = unknownHost || [...hosts.keys()].some((host) => !quota.some((hint) => hint.nodeId === host))

  const warningProps = (limit: 'run' | 'day' | 'node', level: LimitLevel) => ({
    className: level === 'short' ? 'rounded-md border border-warning px-3 py-2 text-warning' : 'text-warning',
    'data-testid': 'flow-gate-warning',
    'data-limit': limit,
    'data-level': level,
  })

  return (
    <div className="space-y-1 text-fg-muted [overflow-wrap:anywhere]" data-testid="flow-gate-estimate">
      {range ? (
        <>
          <p className="text-fg">
            {items === 0 ? t('flows.gateEstimate.none') : t('flows.gateEstimate.range', { count: items, min: range.min, max: range.max })}
          </p>
          <p className="text-xs">{t('flows.gateEstimate.excluded')}</p>
        </>
      ) : null}
      {runLeft === undefined ? null : (
        <p data-testid="flow-gate-run-limit">{t('flows.gateEstimate.runLimit', { used: run.dispatches, max, left: runLeft })}</p>
      )}
      {dayLeft === undefined ? null : (
        <p data-testid="flow-gate-day-limit">{t('flows.gateEstimate.dayLimit', { left: dayLeft, cap })}</p>
      )}
      {quota.map((hint) => (
        <p key={hint.nodeId} className={hint.level ? 'text-warning' : undefined} data-testid="flow-quota" data-short={!!hint.level}>
          {t('flows.quotaLeft', { name: hint.name, count: hint.remaining })}
        </p>
      ))}
      {unknownQuota ? <p>{t('flows.gateEstimate.otherNode')}</p> : null}
      <div role="status" className="space-y-1">
        {announce ? (
          <>
            {limits.map(({ limit, level }) => (
              <p key={limit} {...warningProps(limit, level)}>
                {t(`flows.gateEstimate.${limit}.${items === 0 && level === 'short' ? 'finalOnly' : level}`)}
              </p>
            ))}
            {quota.map(({ nodeId: host, name, share, level }) => (share && level ? (
              <p key={host} {...warningProps('node', level)}>
                {t(`flows.gateEstimate.node.${level === 'short' && share.min === share.max ? 'shortFixed' : level}`, { name, min: share.min, max: share.max })}
              </p>
            ) : null))}
          </>
        ) : null}
      </div>
    </div>
  )
}
