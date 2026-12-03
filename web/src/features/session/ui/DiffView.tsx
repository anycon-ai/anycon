import { useMemo } from 'react'
import { Diff, Hunk, parseDiff } from 'react-diff-view'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import { normalizeDiff } from '../text'

/**
 * unified diff 渲染（react-diff-view）。解析失败时退回纯文本。
 * 缺省自己横向滚动：滚动的框可聚焦、带名字（`label`，缺省「差异」），键盘能滚（Safari 不会把焦点给滚动容器）；
 * 外层已经是滚动框的（`scroll = false`，比如「改动」标签里限高的那一格）就不再套一层，由外层负责。
 */
export function DiffView({ diff, label, scroll = true }: { diff: string; label?: string; scroll?: boolean }) {
  const { t } = useTranslation()
  const files = useMemo(() => {
    try {
      return parseDiff(normalizeDiff(diff), { nearbySequences: 'zip' })
    } catch {
      return null
    }
  }, [diff])
  // 外框常是 overflow-hidden 的圆角框：焦点环画在里面
  const scroller = scroll ? { tabIndex: 0, role: 'region', 'aria-label': label ?? t('tool.diff') } : {}
  const scrollClass = scroll && 'scroll-thin overflow-x-auto focus-visible:-outline-offset-2'
  if (!files || files.length === 0)
    return (
      <pre {...scroller} className={cn('p-3 font-mono text-xs', scrollClass)}>
        {diff}
      </pre>
    )
  return (
    <div {...scroller} className={cn(scrollClass)}>
      {files.map((f, i) => {
        // 一次改了几个文件（Codex fileChange）时，每个文件前面标出文件名
        const path = f.type === 'delete' ? f.oldPath : f.newPath
        return (
          <div key={`${f.oldRevision}-${f.newRevision}-${i}`} data-testid="diff-file" data-path={path}>
            {files.length > 1 && path ? <p className="border-b border-border bg-bg-muted px-3 py-1 font-mono text-xs text-fg-muted">{path}</p> : null}
            <Diff viewType="unified" diffType={f.type} hunks={f.hunks}>
              {(hunks) => hunks.map((h) => <Hunk key={h.content} hunk={h} />)}
            </Diff>
          </div>
        )
      })}
    </div>
  )
}
