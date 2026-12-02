// 标签页标题：「‹页面› – Anycon」；「待处理」的「现在」段有条目时前面加 `(N) `（spec/web.md § 7、§ 10）。
// 两个来源分开写、合在一处拼：个数由 app/bootstrap.ts 的 `updateBadge` 写；页面名由根路由里的 `DocumentTitle` 写——
// 默认是路由 `staticData.title`（i18n 键，最深的一级为准），名字只在 store 里的页面（会话、节点首页）用 `usePageTitle` 盖掉它。
import { useEffect, useSyncExternalStore } from 'react'

declare module '@tanstack/react-router' {
  interface StaticDataRouteOption {
    /** 页面名的 i18n 键，标签页标题用（lib/pageTitle.ts）。 */
    title?: string
    /** 页面名取这个路径参数的值（项目页：项目名就在地址里）。比 `title` 优先。 */
    titleParam?: string
  }
}

const APP = 'Anycon'

/** 拼出完整的标签页标题。 */
export function formatTitle(page: string | null | undefined, count: number): string {
  const base = page ? `${page} – ${APP}` : APP
  return count > 0 ? `(${count}) ${base}` : base
}

let count = 0
let page: string | null = null

function apply(): void {
  if (typeof document !== 'undefined') document.title = formatTitle(page, count)
}

/** 「现在」段的条数（标题前缀）。 */
export function setTitleCount(n: number): void {
  count = n
  apply()
}

/** 当前页面的名字；null = 只写「Anycon」。 */
export function setPageTitle(p: string | null): void {
  page = p
  apply()
}

// 页面自己给的名字：按挂载顺序叠起来，最后挂上的那个算数；卸载时只拿掉自己那一条（新页面的 effect 可能先于旧页面的清理跑）
let overrides: { id: number; title: string }[] = []
let nextId = 1
const listeners = new Set<() => void>()

function emit(): void {
  for (const l of listeners) l()
}

/** 页面自己给的名字（没有时是 undefined，用路由的）。 */
export function useTitleOverride(): string | undefined {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb)
      return () => listeners.delete(cb)
    },
    () => overrides.at(-1)?.title,
    () => undefined,
  )
}

/** 名字只在运行时才知道的页面（会话标题、节点名）：挂载期间用它当页面名；`title` 为空时不覆盖。 */
export function usePageTitle(title: string | null | undefined): void {
  useEffect(() => {
    if (!title) return
    const id = nextId++
    overrides = [...overrides, { id, title }]
    emit()
    return () => {
      overrides = overrides.filter((o) => o.id !== id)
      emit()
    }
  }, [title])
}
