import { useEffect } from 'react'
import { useMatches } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { setPageTitle, useTitleOverride } from '@/lib/pageTitle'

/**
 * 把当前页面的名字写进标签页标题（lib/pageTitle.ts）：页面用 `usePageTitle` 给了名字就用它，
 * 否则取最深一级带 `staticData.title` / `titleParam` 的路由。挂在根路由里，登录页这类外壳之外的页面也有标题。
 */
export function DocumentTitle(): null {
  const { t } = useTranslation()
  const override = useTitleOverride()
  // 选出来的是一个字符串（`k:` + i18n 键 / `p:` + 参数值），重渲染时比较的是值
  const picked = useMatches({
    select: (matches) => {
      for (let i = matches.length - 1; i >= 0; i--) {
        const m = matches[i]!
        const data = m.staticData
        const param = data.titleParam ? (m.params as Record<string, string | undefined>)[data.titleParam] : undefined
        if (param) return `p:${param}`
        if (data.title) return `k:${data.title}`
      }
      return ''
    },
  })
  const fromRoute = picked.startsWith('p:') ? picked.slice(2) : picked.startsWith('k:') ? t(picked.slice(2)) : null
  const page = override ?? fromRoute
  useEffect(() => {
    setPageTitle(page || null)
  }, [page])
  return null
}
