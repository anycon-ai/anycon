// 工具行的「动词 · 对象」（web/DESIGN.md「工具行」）：对话里的工具行和等审批的卡片标题共用。
// 动词用界面字体，对象（命令、路径、网址）用等宽字体；路径相对会话的工作目录显示，放不下时截掉目录、文件名完整。
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import { displayPath, displayUrl } from '../displayPath'
import { toolCommand, toolDescription, toolFileChanges, toolLabel, toolPath, toolQuery, toolUrl, type ToolHeadLike } from '../text'
import { useWorkDir } from './workDirContext'

const MONO = 'font-mono text-[0.8125rem]'

/** 一个路径：目录部分放不下时截断，文件名不收缩（自己也比整行宽时才截）。悬停看完整路径。 */
export function PathText({ path, className, wrap }: { path: string; className?: string; wrap?: boolean }) {
  const p = displayPath(path, useWorkDir())
  if (wrap) {
    return (
      <span className={cn(MONO, '[overflow-wrap:anywhere]', className)} title={p.full} data-testid="tool-path">
        {p.dir + p.name}
      </span>
    )
  }
  return (
    <span className={cn('flex min-w-0', MONO, className)} title={p.full} data-testid="tool-path">
      {p.dir ? <span className="min-w-0 truncate">{p.dir}</span> : null}
      <span className="max-w-full shrink-0 truncate">{p.name}</span>
    </span>
  )
}

// 动词和对象之间留一个真的空格（flex 里不占位置）：读屏和复制出来的文字不会粘在一起
function Verb({ text }: { text: string }) {
  return <span className="shrink-0">{text}</span>
}

/** `wrap`：放不下时在任意位置折行（审批卡片的标题），否则截断成一行（工具行）。 */
const fit = (wrap: boolean | undefined): string => (wrap ? '[overflow-wrap:anywhere]' : 'min-w-0 truncate')

function Mono({ text, title, wrap }: { text: string; title?: string; wrap?: boolean }) {
  return (
    <span className={cn(fit(wrap), MONO)} title={title ?? text}>
      {text}
    </span>
  )
}

function Plain({ text, wrap }: { text: string; wrap?: boolean }) {
  return (
    <span className={fit(wrap)} title={text}>
      {text}
    </span>
  )
}

/**
 * 一次调用的标题：
 * - `shell`：agent 给了说明就是说明，否则是命令本身（不带 `$ `，图标已经说明这是命令）；
 * - `file_edit`：「编辑 <路径>」，一次改多个文件时是 `title`；`file_read`：「读取 <路径>」；
 * - `search`：「搜索「关键词」」；`web`：「打开 <去掉协议的网址>」；
 * - 其余（子 agent、MCP…）：`toolLabel`。
 *
 * `wrap`：等审批的卡片用。标题里可能带着要紧的话（「……并允许本次会话写 /srv/app」），不能截掉，放不下就折行。
 */
export function ToolHead({ tool, wrap }: { tool: ToolHeadLike; wrap?: boolean }) {
  const { t } = useTranslation()
  switch (tool.category) {
    case 'shell': {
      const description = toolDescription(tool)
      return description ? <Plain text={description} wrap={wrap} /> : <Mono text={toolCommand(tool)} wrap={wrap} />
    }
    case 'file_edit':
    case 'file_read': {
      const path = toolPath(tool)
      if (!path || (tool.category === 'file_edit' && toolFileChanges(tool).length > 1)) return <Plain text={tool.title || toolLabel(tool)} wrap={wrap} />
      return (
        <>
          <Verb text={t(tool.category === 'file_edit' ? 'tool.verb.edit' : 'tool.verb.read')} />{' '}
          <PathText path={path} wrap={wrap} />
        </>
      )
    }
    case 'search': {
      const query = toolQuery(tool)
      if (!query) return <Plain text={tool.title || toolLabel(tool)} wrap={wrap} />
      return (
        <>
          <Verb text={t('tool.verb.search')} />{' '}
          <Mono text={t('tool.quoted', { query })} title={query} wrap={wrap} />
        </>
      )
    }
    case 'web': {
      const url = toolUrl(tool)
      if (!url) return <Plain text={tool.title || toolLabel(tool)} wrap={wrap} />
      return (
        <>
          <Verb text={t('tool.verb.open')} />{' '}
          <Mono text={displayUrl(url)} title={url} wrap={wrap} />
        </>
      )
    }
    case 'subagent':
      return <Plain text={toolLabel(tool)} wrap={wrap} />
    default:
      return <Mono text={toolLabel(tool)} wrap={wrap} />
  }
}
