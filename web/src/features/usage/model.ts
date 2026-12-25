// agent 登录账号的用量（daemon.md § 5.8）。全局只有一份：`useNodes` 里每个节点的 `usage`，由 `sync.ts` 和通知写；
// 要显示的地方只从这里读，自己不发请求。
import type { TFunction } from 'i18next'
import type { AgentInfo, UsageWindow } from '@/protocol'
import { useNodes, type NodeEntry } from '@/stores/nodes'
import { useNow } from '@/lib/useNow'

/** 从这里起是警告色 / 危险色（进度条、模型弹层里的文字同一套）。 */
export const USAGE_WARNING = 75
export const USAGE_DANGER = 90

export const usagePercent = (w: UsageWindow): number => Math.max(0, Math.round(w.used_percent))

/** 恢复时间已经过了的是上一个窗口的数，现在是多少不知道：不显示。 */
export const liveWindows = (windows: readonly UsageWindow[] | undefined, now: number): UsageWindow[] => (windows ?? []).filter((w) => w.resets_at_ms == null || w.resets_at_ms > now)

/** 用量记在哪个节点的哪个 agent 上：镜像 agent（`<agent>@<节点>`）用的是源节点上的账号。 */
export function usageOwner(nodeId: string, agent: Pick<AgentInfo, 'id' | 'host'>): { nodeId: string; agentId: string } {
  return agent.host ? { nodeId: agent.host.node_id, agentId: agent.id.split('@', 1)[0] ?? agent.id } : { nodeId, agentId: agent.id }
}

function windowsOf(byId: Readonly<Record<string, NodeEntry>>, nodeId: string | undefined, agent: Pick<AgentInfo, 'id' | 'host'> | undefined): UsageWindow[] | undefined {
  if (!nodeId || !agent) return undefined
  const owner = usageOwner(nodeId, agent)
  return byId[owner.nodeId]?.usage?.find((u) => u.id === owner.agentId)?.limits
}

/** 一个 agent 此刻的用量窗口；`undefined` = 不知道（还没读到、读不到、旧 daemon），空数组 = 没有还算数的窗口。 */
export function useAgentUsage(nodeId: string | undefined, agent: Pick<AgentInfo, 'id' | 'host'> | undefined): UsageWindow[] | undefined {
  const windows = useNodes((s) => windowsOf(s.byId, nodeId, agent))
  const now = useNow(60_000, !!windows?.length)
  return windows && liveWindows(windows, now)
}

/** 账号级窗口里用得最多的那个：它先用完，用完这个 agent 就停了。按模型的窗口不算，换个模型还能用。 */
export function tightest(windows: readonly UsageWindow[] | undefined): UsageWindow | undefined {
  return windows?.filter((w) => !w.model).reduce<UsageWindow | undefined>((top, w) => (!top || w.used_percent > top.used_percent ? w : top), undefined)
}

const DAY_MIN = 1_440

/** 用量窗口的名字：5 小时和一周有固定的叫法，其它长度按天 / 小时 / 分钟写，不知道长度的只说「用量额度」；按模型的窗口后面带模型名。 */
export function limitLabel(t: TFunction, w: Pick<UsageWindow, 'window_minutes' | 'model'>): string {
  const m = w.window_minutes
  const name =
    m == null
      ? t('info.limitUnknown')
      : m === 300
        ? t('info.limit5h')
        : m === 10_080
          ? t('info.limitWeekly')
          : m % DAY_MIN === 0
            ? t('info.limitDays', { count: m / DAY_MIN })
            : m % 60 === 0
              ? t('info.limitHours', { count: m / 60 })
              : t('info.limitMinutes', { count: m })
  return w.model ? `${name} · ${w.model}` : name
}

const DAY_MS = 86_400_000

/** 恢复时间的短写法，好和名称放在同一行：24 小时以内只写时间（只可能指下一次到这个钟点），更久的只写月日（窗口最长一周，不带年份）。 */
export function formatLimitReset(ms: number, lang: string, now: number): string {
  const d = new Date(ms)
  return ms - now < DAY_MS ? d.toLocaleTimeString(lang, { timeStyle: 'short' }) : d.toLocaleDateString(lang, { month: 'short', day: 'numeric' })
}

/** 一个窗口的数值：`short` 和名称放同一行，`full` 是悬停看的完整日期和时间。 */
export function limitValue(t: TFunction, lang: string, w: UsageWindow, now: number): { short: string; full: string } {
  const percent = usagePercent(w)
  if (w.resets_at_ms == null) {
    const text = t('info.limitValue', { percent })
    return { short: text, full: text }
  }
  const full = new Date(w.resets_at_ms).toLocaleString(lang, { dateStyle: 'medium', timeStyle: 'short' })
  return { short: t('info.limitValueResets', { percent, time: formatLimitReset(w.resets_at_ms, lang, now) }), full: t('info.limitValueResets', { percent, time: full }) }
}
