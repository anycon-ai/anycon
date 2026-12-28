import type { ReactNode } from 'react'
import { CalendarClock, ChartNoAxesCombined, ChevronDown, CircleHelp, FileText, GitBranch, Globe, LayoutTemplate, ListTodo, MessageSquare, PanelsTopLeft, PenLine, Puzzle, Reply } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import { safeHttpUrl } from '@/lib/url'
import { Chip, CopyButton } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import type { LocalFiles } from './Markdown'
import { parseContainer, parseMarker } from './assistantMarkers'

/** 任务和自动任务的 ID 只用来辨认，留头尾。 */
const shortId = (id: string | undefined): string | undefined => (id && id.length > 16 ? id.slice(0, 8) + '…' + id.slice(-4) : id)

/** 每个标记都能看到、复制一字不差的原文。 */
function MarkerSource({ raw, title }: { raw: string; title: string }) {
  const { t } = useTranslation()
  return (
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
  )
}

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

  // 引用具体到文档的哪一页、表格的哪个区域或对象
  const place = [
    fields.page_number && t('marker.page', { page: fields.page_number }),
    [fields.sheet, fields.range ?? fields.label ?? fields.object_id].filter(Boolean).join('!'),
  ].filter(Boolean).join(' · ')

  let Icon = Puzzle
  let title = t('marker.unknown')
  let detail: ReactNode = label ?? kind
  let body: string | undefined
  switch (kind) {
    case 'automation':
    case 'automations':
      Icon = CalendarClock
      title = kind === 'automation' ? t('marker.automation') : t('marker.automations')
      detail = shortId(fields.id?.replace(/^Automation_(?=.{12,}$)/, ''))
      break
    case 'created-thread':
      Icon = ListTodo
      title = t('marker.thread')
      // 只有 clientThreadId 时任务还在排队建工作树，没有正式的编号。
      detail = fields.threadId ? <span className="font-mono">{shortId(fields.threadId)}</span> : t('marker.threadQueued')
      break
    case 'artifact-template':
      Icon = LayoutTemplate
      title = t('marker.template')
      detail = <>{fields.display_name || fields.skill_name}{fields.skill_directory && <> · {file(fields.skill_directory)}</>}</>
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
      detail = fields.path && <>{file(fields.path)}{place && ' · ' + place}</>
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
      // 标题里已经写了 [P1] 就不再加
      if (/^\s*P?[0-3]\s*$/i.test(fields.priority ?? '') && !/^\s*\[P\d\]/i.test(title)) title = `[P${fields.priority?.replace(/\D/g, '')}] ${title}`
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
      title = kind === 'git-create-pr' && fields.isDraft === 'true' ? t('marker.draftPr') : t(`marker.${kind}`)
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
      <MarkerSource raw={raw} title={title} />
    </span>
  )
}

/** 提问里推荐的那一项。 */
export function RecommendedMark() {
  const { t } = useTranslation()
  return <Chip tone="accent" className="ml-1.5 align-middle">{t('marker.recommended')}</Chip>
}

/** `:::` 容器：起止行换成卡片的标题栏，中间照常显示。提问只供阅读，在输入框里回答。 */
export function AssistantContainer({ raw, children }: { raw: string; children: ReactNode }) {
  const { t } = useTranslation()
  const { kind, fields, body } = parseContainer(raw)
  let Icon = Puzzle
  let title = t('marker.unknown')
  let detail: string | undefined = kind
  if (kind === 'question_for_user') {
    Icon = CircleHelp
    title = t('marker.question')
    detail = undefined
  } else if (kind === 'writing') {
    Icon = PenLine
    const variant = fields.variant
    title = variant === 'email' || variant === 'chat_message' || variant === 'social_post' || variant === 'document' ? t(`marker.writing-${variant}`) : t('marker.writing')
    detail = fields.subject || fields.title
  }
  return (
    <section aria-label={title} className="my-3 rounded-lg border border-border" data-testid="assistant-container" data-kind={kind}>
      <div className="flex items-center gap-1.5 rounded-t-lg border-b border-border bg-bg-subtle py-1.5 pr-2 pl-3 text-sm text-fg-muted">
        <Icon className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
          <span className="font-medium text-fg">{title}</span>
          {detail ? <span className="ml-1.5">{detail}</span> : null}
        </span>
        {kind === 'writing' && body ? <CopyButton text={body} /> : null}
        <MarkerSource raw={raw} title={title} />
      </div>
      <div className="md-card px-3 py-2.5">{children}</div>
    </section>
  )
}

/** `codex://` 链接只有 Codex 桌面版能打开。拉取请求的审查链接里带着 PR 的网址，就去那里；其余的显示成文字，可以看原文。 */
export function CodexLink({ href, children }: { href: string; children: ReactNode }) {
  const { t } = useTranslation()
  const params = /^codex:\/\/review\/?\?/i.test(href) ? new URLSearchParams(href.slice(href.indexOf('?') + 1).split('#', 1)[0]) : undefined
  const pr = safeHttpUrl(params?.get('pr') ?? '')
  const path = params?.get('path')
  const line = params?.get('line')
  if (pr) return <a href={pr} target="_blank" rel="noopener noreferrer" title={path ? path + (line ? ':' + line : '') + '\n' + pr : pr}>{children}</a>
  return <span>{children}<MarkerSource raw={href} title={t('marker.codexLink')} /></span>
}
