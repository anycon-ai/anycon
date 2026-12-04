import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CODE_BLOCK_HIGHLIGHT_MAX_CHARS, highlightCode, peekHighlight } from '@/lib/highlight'
import { CopyButton } from '@/ui/Misc'

/**
 * 代码块：语言标签 + 复制按钮；高亮异步加载，流式输出期间保持纯文本避免每个 token 重新高亮。
 * 超过 `CODE_BLOCK_HIGHLIGHT_MAX_CHARS` 的不高亮（高亮耗时随长度增长，结果的 HTML 要在主线程上插进页面）。高亮结果有缓存：虚拟滚动里滚回来重新挂载时
 * 第一帧就是高亮过的，行高不跳、也不重算。
 */
export function CodeBlock({ code, lang, streaming }: { code: string; lang?: string; streaming?: boolean }) {
  const { t } = useTranslation()
  const enabled = !streaming && code.length <= CODE_BLOCK_HIGHLIGHT_MAX_CHARS
  const cached = enabled ? peekHighlight(code, lang) : null
  // 异步算出来的结果；只认和当前代码、语言对得上的
  const [done, setDone] = useState<{ code: string; lang?: string; html: string | null } | null>(null)
  const html = cached !== undefined ? cached : done && done.code === code && done.lang === lang ? done.html : null

  useEffect(() => {
    if (cached !== undefined) return
    let cancelled = false
    void highlightCode(code, lang).then((h) => {
      if (!cancelled) setDone({ code, lang, html: h })
    })
    return () => {
      cancelled = true
    }
  }, [code, lang, cached])

  return (
    <div className="my-3 overflow-hidden rounded-lg border border-border bg-bg-subtle" data-testid="code-block" data-highlighted={html !== null}>
      <div className="flex items-center justify-between border-b border-border px-3 py-1 text-xs text-fg-subtle">
        <span className="font-mono">{lang || t('code.text')}</span>
        <CopyButton text={code} label={t('code.copy')} />
      </div>
      {/* 横向滚动的框要能用键盘滚（Safari 不会把焦点给滚动容器）：可聚焦、带名字；外框 overflow-hidden，焦点环画在里面 */}
      <div tabIndex={0} role="region" aria-label={lang ? t('code.labelLang', { lang }) : t('code.label')} className="code-pre scroll-thin overflow-x-auto p-3 focus-visible:-outline-offset-2">
        {html ? (
          // shiki 对代码内容做了转义，输出是受控的 HTML
          <div dangerouslySetInnerHTML={{ __html: html }} />
        ) : (
          <pre>
            <code>{code}</code>
          </pre>
        )}
      </div>
    </div>
  )
}
