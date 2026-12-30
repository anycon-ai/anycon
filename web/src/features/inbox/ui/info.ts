// 一个条目在行里和详情里要显示的文字：标题、所属会话 / 项目 / 节点、等了多久、节点是不是在线。
import { useSyncExternalStore } from 'react'
import { useTranslation } from 'react-i18next'
import { flowName } from '@/features/flows/labels'
import { useTodos } from '@/features/todos/store'
import { cleanHintText } from '@/lib/hint'
import { cleanOneLine } from '@/features/todos/validate'
import { formatRelative } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import type { NodeConnState } from '@/transport/connection'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import type { InboxItem } from '../derive'

// 相对时间（「3 分钟前」）每分钟刷新一次：模型在条目没变时是同一个对象，不会因为时间过去而重渲染，所以这里自己走一个分钟的节拍
// （所有行共用一个定时器，没有行在显示时不起）。
const minuteListeners = new Set<() => void>()
let minuteTimer: ReturnType<typeof setInterval> | null = null
const subscribeMinute = (cb: () => void): (() => void) => {
  minuteListeners.add(cb)
  minuteTimer ??= setInterval(() => minuteListeners.forEach((l) => l()), 60_000)
  return () => {
    minuteListeners.delete(cb)
    if (minuteListeners.size === 0 && minuteTimer) {
      clearInterval(minuteTimer)
      minuteTimer = null
    }
  }
}
const minuteNow = (): number => Math.floor(Date.now() / 60_000)
/** 当前的分钟数：用它当 hook 的依赖，渲染相对时间的组件每分钟重渲染一次。 */
export function useMinute(): number {
  return useSyncExternalStore(subscribeMinute, minuteNow)
}

/** 行上的标题：规则的第一行（多行的把换行换成空格），截到 120 个字符；全文只在详情里。 */
export function ruleTitle(text: string): string {
  const one = cleanOneLine(text.split('\n').filter((l) => l.trim() !== '').join(' '))
  return [...one].length > 120 ? `${[...one].slice(0, 119).join('')}…` : one
}

export interface ItemInfo {
  title: string
  /** 请求属于哪个会话（标题）；不是会话类的条目没有。 */
  sessionTitle?: string
  sessionId?: string
  project?: string
  nodeName: string
  nodeParam: string
  /** 节点现在连得上：连不上时这条是缓存，答复和归档都要等它回来。 */
  online: boolean
  conn?: NodeConnState
  /** 「提出 / 停下来 / 出错 N 分钟前」。待验收的行和详情显示交付做完的时间（`ReviewSince`），不用这一个。 */
  since: string
}

export function useItemInfo(item: InboxItem): ItemInfo {
  const { t, i18n } = useTranslation()
  useMinute()
  const todoId = item.kind === 'twin_question' ? item.question.todo_id : item.kind === 'flow_gate' || item.kind === 'flow_pause' ? item.run.todo_id : undefined
  const todo = useTodos((s) => todoId ? s.nodes[item.nodeId]?.items[todoId] : undefined)
  const node = useNodes((s) => s.byId[item.nodeId])
  const order = useNodes((s) => s.order)
  const listed = useSessions((s) => ('sessionId' in item ? s.list[item.sessionId] : undefined))
  const nodeName = node?.name ?? item.nodeId.slice(0, 8)
  const time = formatRelative(item.sinceMs, i18n.language)
  const base = { nodeName, nodeParam: shortNodeId(item.nodeId, order), online: node?.conn === 'ready', conn: node?.conn }
  switch (item.kind) {
    case 'flow_gate':
    case 'flow_pause':
      return { ...base, title: cleanOneLine(todo?.title) || flowName(t, item.run.flow_id, item.run.flow_name), project: cleanOneLine(item.run.project), since: t('flows.startedSince', { time }) }
    case 'twin_question': return { ...base, title: cleanOneLine(todo?.title) || t('twin.questionTitle'), project: todo?.project ?? undefined, since: t('inbox.waitingSince', { time }) }
    case 'permission':
    case 'plan':
    case 'question':
      return { ...base, title: item.request.title, sessionTitle: listed?.title || item.sessionId, sessionId: item.sessionId, project: listed?.project ?? undefined, since: t('inbox.waitingSince', { time }) }
    case 'waiting':
    case 'error':
      return {
        ...base,
        title: item.session.title || item.session.id,
        sessionId: item.session.id,
        project: item.session.project ?? undefined,
        since: t(item.kind === 'waiting' ? 'inbox.waitingSince' : 'inbox.erroredSince', { time }),
      }
    case 'review':
      return { ...base, title: cleanOneLine(item.todo.title), project: item.todo.project ? cleanOneLine(item.todo.project) : undefined, since: t('inbox.reviewSince', { time }) }
    case 'later':
      return { ...base, title: cleanOneLine(item.todo.title), project: item.todo.project ? cleanOneLine(item.todo.project) : undefined, since: t('inbox.addedSince', { time }) }
    case 'rule':
      return { ...base, title: ruleTitle(item.rule.text), project: item.rule.project ? cleanOneLine(item.rule.project) : undefined, since: t('inbox.proposedSince', { time }) }
    case 'enroll':
      return { ...base, title: t('inbox.enrollTitle', { node: cleanHintText(nodeName) || nodeName }), since: t('inbox.requestedSince', { time }) }
  }
}
