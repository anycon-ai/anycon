// 会话上的用户标注：「完成后提醒」（follow_up）和未读。都是从 `SessionSummary` 算出来的，不存额外状态
// （daemon 只存 `follow_up` 和 `read_seq` 两个字段，spec/web.md § 4.6.1）。
import type { SessionSummary } from '@/protocol'
import { isWorking } from './group'

type MarkFields = Pick<SessionSummary, 'status' | 'background_tasks' | 'archived' | 'follow_up' | 'read_seq' | 'last_seq'>

/**
 * 标了「完成后提醒」（`follow_up`）：会话真正完成时 daemon 提醒一次并清掉标记。归档的会话不算：归档就是「放下了」。
 * 没有「就绪」这一态：「完成」由 daemon 判断（要等后台任务都结束），web 不自己从状态推算。
 */
export function isFollowUp(s: Pick<SessionSummary, 'archived' | 'follow_up'>): boolean {
  return !!s.follow_up && !s.archived
}

/**
 * 未读：会话没在干活（主 turn 和后台任务都停了，[`isWorking`]），并且 `last_seq` 超过已读水位。干活时不亮（流式输出、
 * 后台任务的进度都会让 `last_seq` 一直涨）；归档的不亮。
 * 水位缺失（本地缓存是旧版本写的）当作已读，不然升级后所有旧会话一起亮。
 */
export function isUnread(s: MarkFields): boolean {
  return !s.archived && !isWorking(s) && s.last_seq > (s.read_seq ?? s.last_seq)
}
