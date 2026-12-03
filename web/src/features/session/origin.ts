// 子会话挂在创建它的会话下面（`SessionSummary.origin_session`，docs/spec/web.md § 3.1，ADR-73）。只挂一层：
// 子、孙都挂在最上面那个能挂的祖先下面。
import type { SessionItem } from '@/stores/sessions'

/** 往上最多找这么多层；再深的链按平铺处理。 */
const MAX_DEPTH = 16

/** 能不能挂：父会话没归档，和子会话在同一个节点、同一个项目（或者都是临时会话）。 */
function hangsUnder(child: SessionItem, parent: SessionItem): boolean {
  return !parent.archived && parent.node_id === child.node_id && (parent.project ?? '') === (child.project ?? '')
}

/**
 * 顺着 `origin_session` 往上找最上面那个能挂的祖先。没有父会话、链成环或超过 [`MAX_DEPTH`] 层时返回 `undefined`（平铺）。
 * 返回的祖先自己一定没有能挂的父会话，所以它总是顶层行，挂在它下面的会话不会跟着它消失。
 */
function topAncestor(session: SessionItem, byId: ReadonlyMap<string, SessionItem>): SessionItem | undefined {
  const seen = new Set([session.id])
  let current = session
  for (let depth = 0; ; depth++) {
    const parent = current.origin_session ? byId.get(current.origin_session) : undefined
    if (!parent || !hangsUnder(current, parent)) return current === session ? undefined : current
    if (depth >= MAX_DEPTH || seen.has(parent.id)) return undefined
    seen.add(parent.id)
    current = parent
  }
}

export interface NestedSessions {
  /** 顶层行，按自己和子会话里最近的更新时间倒序：子会话还在动的父会话不会被挤到「再显示」后面。 */
  top: SessionItem[]
  /** 顶层行的 id → 它的子会话，按更新时间倒序。没有子会话的不在里面。 */
  children: ReadonlyMap<string, SessionItem[]>
}

/** 把一组会话分成顶层行和挂在它们下面的子会话。归档的不参与。 */
export function nestSessions(sessions: readonly SessionItem[]): NestedSessions {
  const visible = sessions.filter((s) => !s.archived).sort((a, b) => b.updated_at_ms - a.updated_at_ms)
  const byId = new Map(visible.map((s) => [s.id, s]))
  const top: SessionItem[] = []
  const children = new Map<string, SessionItem[]>()
  const latest = new Map<string, number>()
  for (const s of visible) {
    const root = topAncestor(s, byId)
    const key = root?.id ?? s.id
    // `visible` 已经按时间倒序：每组第一次遇到的就是组里最新的
    if (!latest.has(key)) latest.set(key, s.updated_at_ms)
    if (!root) top.push(s)
    else children.set(root.id, [...(children.get(root.id) ?? []), s])
  }
  top.sort((a, b) => (latest.get(b.id) ?? 0) - (latest.get(a.id) ?? 0))
  return { top, children }
}
