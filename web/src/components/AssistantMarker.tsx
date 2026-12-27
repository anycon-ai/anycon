import type { ReactNode } from 'react'
import { CalendarClock, ChartNoAxesCombined, ChevronDown, FileText, GitBranch, Globe, MessageSquare, PanelsTopLeft, Puzzle, Reply } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import { safeHttpUrl } from '@/lib/url'
import { CopyButton } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import type { LocalFiles } from './Markdown'
import { parseMarker } from './assistantMarkers'

/** 标记本身只提供展示信息。没有来源地址就保留引用编号，不从任务、搜索或文件 ID 拼出网址。 */
export function AssistantMarker({ raw, local }: { raw: string; local?: LocalFiles }) {
  const { t } = useTranslation()
  const { kind, label, fields, refs } = parseMarker(raw)
  const external = (value: string) => {
    const href = safeHttpUrl(value)
    return href ? <a href={href} target="_blank" rel="noopener noreferrer" title={href}>{new URL(href).host}</a> : value
  }
  const file = (path: string) => {
    if (!local) return path
    const resolved = local.resolve(path)
    return resolved !== null ? local.link(resolved, path) : local.unresolved?.(path, path) ?? path
  }

  let Icon = Puzzle
  let title = t('marker.unknown')
  let detail: ReactNode = label ?? kind
  let body: string | undefined
  switch (kind) {
    case 'automation':
    case 'automations':
      Icon = CalendarClock
      title = kind === 'automation' ? t('marker.automation') : t('marker.automations')
      detail = fields.id?.replace(/^Automation_(?=.{12,}$)/, '')
      if (typeof detail === 'string' && detail.length > 16) detail = detail.slice(0, 8) + '…' + detail.slice(-4)
      break
    case 'cite':
    case 'filecite': {
      Icon = kind === 'cite' ? Globe : FileText
      title = kind === 'cite' ? t('marker.cite') : t('marker.file')
      const targets = refs?.filter((r) => /^https?:\/\//i.test(r) && safeHttpUrl(r))
      detail = targets?.length
        ? targets.map((url, i) => <span key={i}>{i > 0 && ' · '}{external(url)}</span>)
        : refs && refs.length > 1 ? refs.length : undefined
      break
    }
    case 'codex-file-citation':
      Icon = FileText
      title = t('marker.file')
      detail = fields.path && file(fields.path)
      break
    case 'visualize':
    case 'codex-inline-vis':
      Icon = ChartNoAxesCombined
      title = t('marker.visualization')
      // 旧格式的相对文件名以 Codex 的可视化目录为基准，并非会话的工作目录。
      detail = fields.path && /^(?:\/|[a-z]:[\\/])/i.test(fields.path) ? file(fields.path) : fields.path ?? fields.file
      break
    case 'codex-followup':
      Icon = Reply
      title = t('marker.followup')
      body = fields.prompt
      break
    case 'code-comment':
      Icon = MessageSquare
      title = fields.title || t('marker.review')
      detail = fields.file && <>{file(fields.file)}{fields.start && ':' + fields.start}{fields.end && fields.end !== fields.start && '–' + fields.end}</>
      body = fields.body
      break
    case 'browser-complete':
      Icon = PanelsTopLeft
      title = t('marker.browser')
      detail = fields.title
      break
    case 'git-stage':
    case 'git-commit':
    case 'git-create-branch':
    case 'git-push':
    case 'git-create-pr':
      Icon = GitBranch
      title = t(`marker.${kind}`)
      detail = <>{fields.branch || fields.cwd}{kind === 'git-create-pr' && fields.url && <> · {external(fields.url)}</>}</>
      break
  }

  const card = kind === 'automation' || kind === 'automations' || !!body
  return (
    <span className={cn('inline-flex max-w-full items-center gap-1.5 border border-border bg-bg-subtle align-middle text-fg-muted', card ? 'my-1 rounded-lg px-3 py-2 text-sm' : 'mx-0.5 rounded-md px-1.5 py-0.5 text-xs')} data-testid="assistant-marker">
      <Icon className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
      <span className="min-w-0 [overflow-wrap:anywhere]">
        <span className="font-medium text-fg">{title}</span>
        {detail ? <span className={cn('ml-1.5', kind === 'automation' && 'font-mono text-xs')}>{detail}</span> : null}
        {body && <span className="mt-1 block whitespace-pre-wrap">{body}</span>}
      </span>
      <Popover.Root>
        <Popover.Trigger type="button" aria-label={t('marker.sourceOf', { title })} title={t('marker.source')} className="relative shrink-0 rounded p-1 after:absolute after:-inset-1 hover:bg-bg-hover data-[state=open]:bg-bg-hover">
          <ChevronDown aria-hidden className="size-3.5" />
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content aria-label={t('marker.source')} collisionPadding={12} sideOffset={6} className="anim-pop scroll-thin z-50 max-h-[var(--radix-popover-content-available-height)] w-96 max-w-[calc(100vw-1.5rem)] overflow-auto rounded-lg border border-border bg-surface p-3 shadow-pop">
            <div className="mb-2 flex items-center justify-between text-xs text-fg-muted">
              {t('marker.source')}
              <CopyButton text={raw} />
            </div>
            <pre className="text-xs whitespace-pre-wrap [overflow-wrap:anywhere]">{raw}</pre>
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
    </span>
  )
}
