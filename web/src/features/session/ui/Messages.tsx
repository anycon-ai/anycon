import { createContext, lazy, Suspense, useContext, useEffect, useState, type ComponentType, type ReactNode } from 'react'
import { AlertTriangle, Check, ChevronRight, CircleDashed, Clock, Copy, Image as ImageIcon, ListChecks, Loader2, Pencil, RefreshCw, RotateCw, Trash2, Undo2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { ToolResultDetail } from '@/protocol'
import { Markdown } from '@/components/Markdown'
import { copyText } from '@/lib/clipboard'
import { isRecord } from '@/lib/guards'
import { compactNumber, formatCost } from '@/lib/format'
import { useIsPhone } from '@/lib/useMediaQuery'
import type { TFunction } from 'i18next'
import type { PendingMessage } from '@/stores/drafts'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Chip, CopyButton } from '@/ui/Misc'
import { MessageTodoMenu } from '@/features/todos/ui/MessageTodoMenu'
import { errorExplanation, errorExtras, errorSeverity } from '../errors'
import { gitEventText } from '@/features/worktree/eventText'
import { describeAttachmentFailure } from '@/features/attachments/errors'
import { MessageAttachments } from '@/features/attachments/ui/MessageAttachments'
import type { AssistantBlock, ErrorBlock, GitSystemBlock, PlanBlock, SystemBlock, ThinkingBlock, ToolBlock, TurnDoneBlock, UserBlock } from '../reducer'
import { countCalls, subagentState, type ToolTree } from '../subagents'
import { diffStats, splitLines, syntheticDiff, toolCommand, toolLabel, toolOutputText, toolPath } from '../text'
import { AgentInputLine } from './AgentInput'
import { ForkIcon } from './ForkIcon'
import { ApprovalBadge, ApprovalNote, type MergedApproval } from './PermissionCard'
import { useSessionLocalFiles } from './localFilesContext'
import { ToolImage } from './ToolImage'
import { useToolFiles } from './toolFilesContext'
import { TaskList, TaskLiveContext } from './Tasks'
import { PathText, ToolHead } from './ToolHead'
import { CATEGORY_ICON, THINKING_ICON } from './toolIcons'

const DiffView = lazy(() => import('./DiffView').then((m) => ({ default: m.DiffView })))

// ---- 用户消息 ----

const messageActionClass = 'inline-flex items-center rounded-md p-1.5 text-fg-muted hover:bg-bg-hover hover:text-fg'

/**
 * 消息被标了「可能没有送达」（`block.deliveryUncertain`）时，气泡下面显示提示和重发入口。`onResend` 不给（离线、已归档）就只显示提示；
 * `resent` 为 true 表示用户已经重发过一次，按钮换成「已重发」。重发是用户的决定，daemon 不会自动重发（可能重复）。
 */
/**
 * 用户消息。`rewind`：开启一轮的消息下面的「回退到这里」图标，宽屏上悬停、键盘聚焦时才露出来，触屏上一直在。
 */
export function UserBubble({ block, nodeId, onResend, resent, rewind, readOnly }: {
  block: UserBlock
  nodeId?: string
  onResend?: () => void
  resent?: boolean
  rewind?: MessageAction
  readOnly?: boolean
}) {
  const { t } = useTranslation()
  return (
    <div className="group flex flex-col items-end gap-1.5" data-seq={block.seq} data-testid="message-user" data-delivery={block.deliveryUncertain ? 'uncertain' : undefined}>
      <MessageAttachments nodeId={nodeId} attachments={block.attachments} />
      {block.content || block.attachments.length === 0 ? (
        <div className={cn('max-w-[min(85%,56rem)] rounded-2xl px-4 py-2.5 text-fg-strong', block.deliveryUncertain ? 'border border-dashed border-warning bg-warning-subtle' : 'bg-bg-muted')}>
          <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{block.content}</p>
        </div>
      ) : null}
      <div className="-mr-1.5 -mt-1 flex opacity-0 transition-opacity empty:hidden group-hover:opacity-100 focus-within:opacity-100 has-aria-expanded:opacity-100 [@media(hover:none)]:opacity-100">
        {block.content && !readOnly ? <MessageTodoMenu text={block.content} seq={block.seq} triggerClassName={messageActionClass} /> : null}
        {rewind ? <IconAction action={rewind} label={t('rewind.action')} icon={<Undo2 className="size-3.5" aria-hidden />} testId="message-rewind" /> : null}
      </div>
      {block.agentInputs?.map((note) => <AgentInputLine key={note.seq} note={note} align="end" />)}
      {block.deliveryUncertain ? (
        <div className="flex flex-wrap items-center justify-end gap-2 text-xs text-fg-subtle" data-testid="message-delivery-uncertain">
          <Chip tone="warning">{t('message.deliveryUncertain')}</Chip>
          {resent ? (
            <span className="inline-flex items-center gap-1" data-testid="message-resent">
              <Check className="size-3" />
              {t('message.resent')}
            </span>
          ) : onResend ? (
            <button type="button" className="inline-flex items-center gap-1 hover:text-fg" onClick={onResend} data-testid="message-resend">
              <RotateCw className="size-3" />
              {t('message.resend')}
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/** 还没被事件流确认的用户消息：发送中 / 排队 / 未发送 / 失败。 */
export function PendingBubble({ msg, nodeId, onRetry, onEdit, onDelete }: { msg: PendingMessage; nodeId?: string; onRetry: () => void; onEdit: () => void; onDelete: () => void }) {
  const { t } = useTranslation()
  const unsent = msg.state === 'unsent' || msg.state === 'failed'
  return (
    <div className="flex flex-col items-end gap-1" data-testid="message-user" data-state={msg.state}>
      <MessageAttachments nodeId={nodeId} attachments={msg.attachments ?? []} />
      {msg.content || !msg.attachments?.length ? (
        <div className={cn('max-w-[min(85%,56rem)] rounded-2xl px-4 py-2.5 text-fg-strong', unsent ? 'border border-dashed border-warning bg-warning-subtle' : 'bg-bg-muted/70')}>
          <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{msg.content}</p>
        </div>
      ) : null}
      <div className="flex items-center gap-2 text-xs text-fg-subtle">
        {msg.state === 'sending' ? (
          <span className="inline-flex items-center gap-1">
            <Loader2 className="size-3 animate-spin" />
            {t('message.sending')}
          </span>
        ) : msg.state === 'accepted' ? (
          <span className="inline-flex items-center gap-1">
            <Check className="size-3" />
            {t('message.sent')}
          </span>
        ) : msg.state === 'queued' ? (
          <span className="inline-flex items-center gap-1 text-info" data-testid="message-queued">
            <Clock className="size-3" />
            {t('message.queued')}
          </span>
        ) : (
          <>
            <Chip tone={msg.state === 'failed' ? 'danger' : 'warning'} testId="message-unsent-badge">
              {msg.state === 'failed' ? t('message.failed') : t('message.unsent')}
            </Chip>
            {msg.error ? <span className="text-danger" data-testid="message-unsent-error" data-reason={msg.error}>{msg.error === 'archived' ? t('session.archivedHint') : (describeAttachmentFailure(msg.error, t) ?? t(`errors.rpc.${msg.error}`, { defaultValue: msg.error }))}</span> : null}
            <button type="button" className="inline-flex items-center gap-1 hover:text-fg" onClick={onRetry} data-testid="message-retry">
              <RotateCw className="size-3" />
              {t('message.retry')}
            </button>
            <button type="button" className="inline-flex items-center gap-1 hover:text-fg" onClick={onEdit}>
              <Pencil className="size-3" />
              {t('message.edit')}
            </button>
            <button type="button" className="inline-flex items-center gap-1 hover:text-danger" onClick={onDelete}>
              <Trash2 className="size-3" />
              {t('message.delete')}
            </button>
          </>
        )}
      </div>
    </div>
  )
}

// ---- assistant 文本 ----

export function AssistantMessage({ block, readOnly }: { block: AssistantBlock; readOnly?: boolean }) {
  const { t } = useTranslation()
  const isPhone = useIsPhone()
  const [copied, setCopied] = useState(false)
  // agent 写的本地文件路径指节点上的文件（web.md § 4.6「本地文件链接」）
  const local = useSessionLocalFiles()
  return (
    <div className="group relative" data-seq={block.seq} data-testid="message-assistant" data-done={block.done}>
      <Markdown assistant text={block.text} streaming={!block.done} local={local} />
      {!readOnly ? <MessageTodoMenu text={block.text} seq={block.seq} /> : null}
      {/* 手机上省去会遮住正文的常驻按钮。宽屏无悬停时一直显示；有悬停时在悬停或聚焦时显示。复制成功的对勾始终可见。 */}
      {!isPhone ? (
        <button
          type="button"
          aria-label={t('message.copyMarkdown')}
          data-copied={copied}
          className="absolute -top-1 right-0 rounded-md border border-border bg-surface p-1.5 text-fg-subtle opacity-0 shadow-sm transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 focus:opacity-100 data-[copied=true]:opacity-100 [@media(hover:none)]:opacity-100"
          onClick={() => {
            copyText(block.text).then(
              () => {
                setCopied(true)
                setTimeout(() => setCopied(false), 1500)
              },
              () => toast.error(t('common.copyFailed')),
            )
          }}
        >
          {copied ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
        </button>
      ) : null}
    </div>
  )
}

// ---- 思考 ----

export function ThinkingView({ block }: { block: ThinkingBlock }) {
  const { t } = useTranslation()
  const local = useSessionLocalFiles()
  const mode = usePrefs((s) => s.thinkingDisplay)
  const [open, setOpen] = useState(mode === 'expanded')
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (block.done) return
    const id = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(id)
  }, [block.done])
  const hasText = block.text.trim().length > 0
  // 想完了却没有内容（有的 agent 只报一个空的思考块）：一行点不开的「思考了 0 秒」没有信息，不画
  if (mode === 'hidden' || (block.done && !hasText)) return null
  const ms = block.done ? (block.durationMs ?? 0) : now - block.ts
  const secs = Math.max(1, Math.round(ms / 1000))
  const lastLines = splitLines(block.text).filter(Boolean).slice(-2).join('\n')
  // 不到 1 秒的不报秒数：「思考过」
  const label = !block.done ? t('thinking.running') : ms < 1000 ? t('thinking.brief') : t('thinking.done', { seconds: secs })
  return (
    // 和工具行同一种行：「思考了 3 秒 ›」，点开在下面缩进显示思考内容
    <div className="text-sm" data-testid="thinking-block" data-done={block.done}>
      <div className={STEP_WRAP}>
        <button type="button" className={cn(STEP_ROW, stepTone(false))} aria-expanded={open} onClick={() => setOpen((v) => !v)} disabled={!hasText}>
          <StepIcon icon={THINKING_ICON} />
          <span className={cn('min-w-0 truncate', !block.done && 'animate-pulse-soft')}>{label}</span>
          {hasText ? <StepChevron open={open} /> : null}
        </button>
      </div>
      {open && hasText ? <div className="ml-1.5 mt-1 border-l-2 border-border pl-3 text-fg-muted [--md-strong:currentColor]"><Markdown assistant text={block.text} streaming={!block.done} local={local} /></div> : null}
      {!open && !block.done && lastLines ? <p className="ml-1.5 line-clamp-2 whitespace-pre-wrap border-l-2 border-border pl-3 text-xs text-fg-subtle">{lastLines}</p> : null}
    </div>
  )
}

// ---- 工具 ----

const COLLAPSE_LINES = 20

/**
 * 工具行、思考行、子 agent 行和收起的步骤共用的一行（web/DESIGN.md「工具行」）：图标槽 · 文字 · 附带信息 · 展开箭头。
 * 外层用负外边距把悬停的底色往两边多铺一点，图标仍然和正文左边对齐；细指针下 28px 高，粗指针 32px。
 */
export const STEP_WRAP = '-mx-1.5 flex min-w-0 items-center gap-1'
export const STEP_ROW = 'flex min-h-7 min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 text-left text-sm enabled:hover:bg-bg-hover pointer-coarse:min-h-8'
/** 安静的一层：灰字，悬停变正文色；失败的是红字。 */
export function stepTone(failed: boolean): string {
  return failed ? 'text-danger' : 'text-fg-muted enabled:hover:text-fg'
}

/** 固定宽度的图标槽：运行中的转圈也画在这里，行宽不随状态跳。 */
export function StepIcon({ icon: Icon, spinning }: { icon: ComponentType<{ className?: string }>; spinning?: boolean }) {
  const { t } = useTranslation()
  return (
    <span className="grid size-3.5 shrink-0 place-items-center">
      {spinning ? <Loader2 className="size-3.5 animate-spin" role="img" aria-label={t('status.session.running')} /> : <Icon className="size-3.5" aria-hidden />}
    </span>
  )
}

export function StepChevron({ open }: { open: boolean }) {
  return <ChevronRight className={cn('size-3.5 shrink-0 transition-transform', open && 'rotate-90')} aria-hidden />
}

/**
 * 一次工具调用：收起时一行，点开看输出。`head` 是「动词 · 对象」（`ToolHead`），`meta` 是附带信息（+N −N、结果数）。
 * `actions` 紧跟在标题后面（标题本身是一个按钮，不能把按钮套在里面）；`below` 画在输出下面，和展开 / 收起无关。
 */
function ToolFrame({ block, head, children, defaultOpen, meta, actions, below }: { block: ToolBlock; head: ReactNode; children?: ReactNode; defaultOpen?: boolean; meta?: ReactNode; actions?: ReactNode; below?: ReactNode }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(!!defaultOpen)
  // 转到后台的调用（后台命令、Workflow）：结果只是「已在后台启动」，真正的结果在补来的那条（或挂着的任务）里
  const state = subagentState(block, useContext(TaskLiveContext))
  const failed = state === 'error'
  const running = state === 'running'
  const background = state === 'background'
  const approval = useContext(ApprovalContext)
  // 并进来的审批也是展开后能看的内容：没有输出的调用照样点得开
  const expandable = !!children || !!approval
  return (
    // 收起时是一行灰字（失败的是红字），不画卡片；展开的输出 / diff 放在下面的框里
    <div className="text-sm" data-testid="tool-block" data-category={block.category} data-state={state}>
      <div className={STEP_WRAP}>
        <button type="button" className={cn(STEP_ROW, stepTone(failed), actions ? 'flex-initial pr-0' : undefined)} aria-expanded={open} onClick={() => setOpen((v) => !v)} disabled={!expandable}>
          <StepIcon icon={CATEGORY_ICON[block.category]} spinning={running || background} />
          <span className="flex min-w-0 items-center gap-1.5">{head}</span>
          {/* 各段之间的空格只给读屏和复制的文字用，flex 里不占位置；失败不只靠红色：后面跟一个词 */}
          {failed ? <> <span className="shrink-0 text-xs" data-testid="tool-failed">{t('tool.failed')}</span></> : null}
          {background ? <> <span className="shrink-0 text-xs">{t('tool.background')}</span></> : null}
          {meta ? <> {meta}</> : null}
          <TruncationBadges detail={block.result?.detail} />
          {approval ? <> <ApprovalBadge approval={approval} /></> : null}
          {expandable ? <StepChevron open={open} /> : null}
        </button>
        {actions}
      </div>
      {open && approval ? <div className="mt-1"><ApprovalNote approval={approval} /></div> : null}
      {open && children ? <div className={cn('mt-1 overflow-hidden rounded-lg border', failed ? 'border-danger/60' : 'border-border')}>{children}</div> : null}
      {below}
    </div>
  )
}

/**
 * daemon 对大输出做了截断时的小角标（spec/daemon.md § 12）：`output` 保留头尾、丢掉中间 N 字节；
 * 实时输出累计超过上限后不再转发 delta（最终 `output` 仍是头尾截断的完整输出）。
 */
export function TruncationBadges({ detail }: { detail: ToolResultDetail | null | undefined }) {
  const { t, i18n } = useTranslation()
  const dropped = detail?.output_truncated_bytes
  const live = detail?.live_output_truncated
  if (!dropped && !live) return null
  return (
    <>
      {dropped ? (
        <Chip tone="warning" testId="tool-truncated" title={t('tool.truncatedHint')}>
          {t('tool.truncated', { bytes: dropped.toLocaleString(i18n.language) })}
        </Chip>
      ) : null}
      {live ? (
        <Chip tone="warning" testId="tool-live-truncated" title={t('tool.liveTruncatedHint')}>
          {t('tool.liveTruncated')}
        </Chip>
      ) : null}
    </>
  )
}

/** 展开后的完整命令：标题行放不下的部分在这里折行显示，右上角可以复制（复制的是命令本身，不带 `$ `）。 */
function CommandLine({ command }: { command: string }) {
  const { t } = useTranslation()
  return (
    <div className="flex items-start gap-2 bg-bg px-3 py-2" data-testid="tool-command">
      <pre className="min-w-0 flex-1 font-mono text-xs leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">
        <span className="select-none text-fg-subtle">$ </span>
        {command}
      </pre>
      <CopyButton text={command} label={t('tool.copyCommand')} iconOnly className="-mr-1.5 -mt-0.5 shrink-0" />
    </div>
  )
}

function Terminal({ text, error, running }: { text: string; error?: boolean; running?: boolean }) {
  const { t } = useTranslation()
  const lines = splitLines(text)
  const [all, setAll] = useState(false)
  const folded = !all && lines.length > COLLAPSE_LINES
  const shown = folded ? lines.slice(0, COLLAPSE_LINES) : lines
  // 还在跑、暂时没有输出（流式输出的 agent 如 Codex 一开始就是这样）：不能说「没有输出」
  if (!text) return running ? null : <p className="px-3 py-2 text-xs text-fg-subtle">{t('tool.noOutput')}</p>
  return (
    <div className="bg-bg">
      {/* 自己滚动的框要能用键盘滚（Safari 不会把焦点给滚动容器）：可聚焦、带名字；外框 overflow-hidden，焦点环画在里面 */}
      <pre tabIndex={0} role="region" aria-label={t('tool.output')} className={cn('scroll-thin max-h-96 overflow-auto px-3 py-2 font-mono text-xs leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere] focus-visible:-outline-offset-2', error && 'text-danger')} data-testid="tool-output">
        {shown.join('\n')}
      </pre>
      {folded ? (
        <button type="button" className="w-full border-t border-border px-3 py-1.5 text-xs text-accent-text hover:bg-bg-hover" onClick={() => setAll(true)}>
          {t('tool.showMore', { count: lines.length - COLLAPSE_LINES })}
        </button>
      ) : null}
    </div>
  )
}

/** daemon 能经 `session.read_file` 读出来的图片（PNG / JPEG / GIF / WebP）：按扩展名，或者结果里带着图片（扩展名对不上的截图）。 */
const READABLE_IMAGE = /\.(png|jpe?g|gif|webp)$/i

function readsImage(block: ToolBlock, path: string): boolean {
  if (READABLE_IMAGE.test(path)) return true
  const out = block.result?.output
  return Array.isArray(out) && out.some((p: unknown) => isRecord(p) && p.type === 'image')
}

/**
 * 「读文件」：读的是图片、并且读成功了时，标题后紧跟一个图片按钮，点了在这一行下面展开 agent 读的那张图
 * （`session.read_file`，web.md § 4.6「读文件的图片」）；再点收起。节点不支持（没有 [`useToolFiles`]）时没有按钮。
 */
function FileReadView({ block, output, failed }: { block: ToolBlock; output: string; failed: boolean | undefined }) {
  const { t } = useTranslation()
  const files = useToolFiles()
  const [shown, setShown] = useState(false)
  const path = toolPath(block)
  const canShow = !!files && !!path && !!block.result && !block.result.isError && readsImage(block, path)
  return (
    <ToolFrame
      block={block}
      head={<ToolHead tool={block} />}
      actions={
        canShow ? (
          <button
            type="button"
            className={cn('inline-flex size-6 shrink-0 items-center justify-center rounded-md hover:bg-bg-hover hover:text-fg', shown ? 'text-accent-text' : 'text-fg-subtle')}
            aria-pressed={shown}
            aria-label={shown ? t('tool.image.hide') : t('tool.image.show')}
            title={shown ? t('tool.image.hide') : t('tool.image.show')}
            onClick={() => setShown((v) => !v)}
            data-testid="tool-image-toggle"
          >
            <ImageIcon className="size-3.5" aria-hidden />
          </button>
        ) : undefined
      }
      below={canShow && shown && files && path ? <ToolImage nodeId={files.nodeId} sessionId={files.sessionId} toolCallId={block.toolId} path={path} /> : undefined}
    >
      {output ? <Terminal text={output} error={failed} /> : undefined}
    </ToolFrame>
  )
}

export function ToolView({ block }: { block: ToolBlock }) {
  const { t } = useTranslation()
  const output = toolOutputText(block)
  const failed = block.result?.isError
  const exit = block.result?.detail?.exit_code
  // 没有参数的调用（如 advisor 的 `{}`）不画空的输入框
  const hasInput = block.input != null && !(typeof block.input === 'object' && !Array.isArray(block.input) && Object.keys(block.input).length === 0)

  switch (block.category) {
    case 'shell': {
      const command = toolCommand(block)
      return (
        <ToolFrame
          block={block}
          head={<ToolHead tool={block} />}
          meta={exit != null && exit !== 0 ? <Chip tone="danger">{t('tool.exitCode', { code: exit })}</Chip> : undefined}
        >
          <CommandLine command={command} />
          {/* 还在跑、没有输出时 Terminal 什么都不画：分隔线也别画 */}
          {output || block.result ? (
            <div className="border-t border-border">
              <Terminal text={output} error={failed} running={!block.result} />
            </div>
          ) : null}
        </ToolFrame>
      )
    }
    case 'file_edit': {
      const diff = block.result?.detail?.unified_diff || syntheticDiff(block)
      const stats = diff ? diffStats(diff) : null
      return (
        <ToolFrame
          block={block}
          head={<ToolHead tool={block} />}
          meta={stats ? <span className="shrink-0 font-mono text-xs"><span className="text-success">+{stats.added}</span> <span className="text-danger">−{stats.removed}</span></span> : undefined}
        >
          {diff ? (
            <Suspense fallback={<p className="px-3 py-2 text-xs text-fg-subtle">…</p>}>
              <DiffView diff={diff} />
            </Suspense>
          ) : output ? (
            <Terminal text={output} error={failed} />
          ) : undefined}
        </ToolFrame>
      )
    }
    case 'file_read':
      return <FileReadView block={block} output={output} failed={failed} />
    case 'search': {
      const n = block.result?.detail?.match_count
      const path = block.detail?.path
      return (
        <ToolFrame
          block={block}
          head={<ToolHead tool={block} />}
          meta={
            n != null || path ? (
              <>
                {n != null ? <span className="shrink-0 text-xs" data-testid="tool-search-count">{t('tool.results', { count: n })}</span> : null}
                {path ? <> <PathText path={path} className="text-xs" /></> : null}
              </>
            ) : undefined
          }
        >
          {output ? <Terminal text={output} error={failed} /> : undefined}
        </ToolFrame>
      )
    }
    case 'web':
      return (
        <ToolFrame block={block} head={<ToolHead tool={block} />}>
          {output ? <Terminal text={output} error={failed} /> : undefined}
        </ToolFrame>
      )
    default:
      return (
        <ToolFrame block={block} head={<ToolHead tool={block} />}>
          {hasInput || output ? (
            <div className="space-y-2 p-3">
              {hasInput ? (
                <pre tabIndex={0} role="region" aria-label={t('tool.input')} className="scroll-thin max-h-60 overflow-auto font-mono text-xs focus-visible:-outline-offset-2">
                  {safeJson(block.input)}
                </pre>
              ) : null}
              {output ? <Terminal text={output} error={failed} /> : null}
            </div>
          ) : undefined}
        </ToolFrame>
      )
  }
}

/** 并进这次调用的审批（`pairApprovals`）：由 `ToolNode` 给，每次调用各给各的，子 agent 里的调用拿到的是空。 */
const ApprovalContext = createContext<MergedApproval | undefined>(undefined)

/** 一次工具调用：启动子 agent 的（或下面挂着子调用的）画成子 agent 块，其余照常。`approval`：批准它的那条审批记录。 */
export function ToolNode({ block, tree, approval }: { block: ToolBlock; tree: ToolTree; approval?: MergedApproval }) {
  const view = block.category === 'subagent' || tree.children.has(block.toolId) ? <SubagentView block={block} tree={tree} /> : <ToolView block={block} />
  return (
    <ApprovalContext.Provider value={approval}>
      {view}
      {/* 这次调用启动的后台任务（workflow、后台子 agent / 命令）：进度画在工具行下面 */}
      {block.tasks?.length ? <TaskList tasks={block.tasks} /> : null}
    </ApprovalContext.Provider>
  )
}

/**
 * 子 agent：一行标题（说明、调用次数、状态），展开后是它内部的调用（缩进一级）和最后的结果。
 * 收起且还在跑时，下面带一行它最近的那次调用，几个并行的子 agent 各自的进度一眼能看到。
 */
export function SubagentView({ block, tree }: { block: ToolBlock; tree: ToolTree }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const kids = tree.children.get(block.toolId) ?? []
  const state = subagentState(block, useContext(TaskLiveContext))
  const active = state === 'running' || state === 'background'
  const calls = countCalls(block.toolId, tree)
  // 后台子 agent 的第一条结果只是「已在后台启动」，结束时补的那条（或任务的终态）才是它的总结
  const output = state === 'done' || state === 'error' ? toolOutputText(block) : ''
  const last = kids.at(-1)
  const local = useSessionLocalFiles()
  const approval = useContext(ApprovalContext)
  return (
    <div className="text-sm" data-testid="tool-block" data-category="subagent" data-state={state}>
      <div className={STEP_WRAP}>
        <button type="button" className={cn(STEP_ROW, stepTone(state === 'error'))} aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          <StepIcon icon={CATEGORY_ICON.subagent} spinning={active} />
          <span className="min-w-0 truncate" title={toolLabel(block)}>
            {toolLabel(block)}
          </span>
          {calls > 0 ? ' ' : null}
          {calls > 0 ? (
            <span className="shrink-0 text-xs" data-testid="subagent-calls">
              {t('tool.subagentCalls', { count: calls })}
            </span>
          ) : null}
          {state === 'background' ? <> <span className="shrink-0 text-xs">{t('tool.background')}</span></> : null}
          {state === 'error' ? <> <span className="shrink-0 text-xs" data-testid="tool-failed">{t('tool.failed')}</span></> : null}
          {approval ? <> <ApprovalBadge approval={approval} /></> : null}
          <StepChevron open={open} />
        </button>
      </div>
      {open ? (
        <div className="ml-1.5 mt-1 space-y-1 border-l-2 border-border pl-3" data-testid="subagent-children">
          {approval ? <ApprovalNote approval={approval} /> : null}
          {kids.map((k) => (
            <ToolNode key={k.key} block={k} tree={tree} />
          ))}
          {output ? (
            <div className={cn('scroll-thin max-h-96 overflow-auto rounded-lg border px-3 py-2 text-fg-muted', state === 'error' ? 'border-danger/60' : 'border-border')} data-testid="subagent-result">
              <Markdown assistant text={output} local={local} />
            </div>
          ) : null}
        </div>
      ) : active && last ? (
        <div className="ml-1.5 border-l-2 border-border pl-3" data-testid="subagent-latest">
          <ToolNode block={last} tree={tree} />
        </div>
      ) : null}
    </div>
  )
}

function safeJson(v: unknown): string {
  try {
    return JSON.stringify(v, null, 2)
  } catch {
    return String(v)
  }
}

// ---- plan ----

export function PlanCard({ block }: { block: PlanBlock }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(true)
  const done = block.entries.filter((e) => e.status === 'completed').length
  return (
    <div className="rounded-lg border border-border bg-bg-subtle text-sm" data-testid="plan-card">
      <button type="button" className="flex w-full items-center gap-2 px-3 py-2 text-left" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <ListChecks className="size-4 text-fg-subtle" aria-hidden />
        <span className="flex-1 font-medium">{t('plan.title')}</span>
        <span className="text-xs text-fg-subtle">
          {done}/{block.entries.length}
        </span>
        <ChevronRight className={cn('size-4 text-fg-subtle transition-transform', open && 'rotate-90')} aria-hidden />
      </button>
      {open ? (
        <ul className="space-y-1 border-t border-border px-3 py-2">
          {block.entries.map((e, i) => (
            <li key={i} className="flex items-start gap-2" data-status={e.status}>
              {e.status === 'completed' ? <Check className="mt-0.5 size-4 shrink-0 text-success" aria-label={t('plan.completed')} /> : e.status === 'in_progress' ? <Loader2 className="mt-0.5 size-4 shrink-0 animate-spin text-accent-text" aria-label={t('plan.inProgress')} /> : <CircleDashed className="mt-0.5 size-4 shrink-0 text-fg-subtle" aria-label={t('plan.pending')} />}
              <span className={cn(e.status === 'completed' && 'text-fg-subtle line-through')}>{e.content}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}

// ---- 用量 ----

/** 收尾行里的用时：按界面语言写（「3 分 12 秒」/「3m 12s」）。 */
function turnDuration(ms: number, t: TFunction): string {
  const s = Math.max(1, Math.round(ms / 1000))
  if (s < 60) return t('turn.done.sec', { s })
  const m = Math.floor(s / 60)
  if (m < 60) return t('turn.done.min', { m, s: s % 60 })
  return t('turn.done.hour', { h: Math.floor(m / 60), m: m % 60 })
}

/** 这个 turn 能如实说出来的事实：用时（agent 报的 `usage.duration_ms`）、改了几个文件（`filesChanged`，推不出来就没有）。为 0 的不说。 */
export function turnFacts(block: TurnDoneBlock, t: TFunction): string[] {
  const out: string[] = []
  const ms = block.usage?.duration_ms ?? 0
  if (ms > 0) out.push(t('turn.done.took', { duration: turnDuration(ms, t) }))
  if (block.filesChanged !== undefined && block.filesChanged > 0) out.push(t('turn.done.files', { count: block.filesChanged }))
  return out
}

/**
 * 一次描边的对勾（`.moment-check`，index.css）：`animate` 时画一遍，否则直接是画好的样子。
 * 路径用 `pathLength = 1`，描边动画只动 `stroke-dashoffset`，和图标大小无关。
 */
function FinishCheck({ animate }: { animate: boolean }) {
  return (
    <svg viewBox="0 0 16 16" className={cn('size-3.5 shrink-0 text-success', animate && 'moment-check')} fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden data-testid="turn-check" data-animate={animate ? 'true' : undefined}>
      <path d="M3.5 8.5 6.5 11.5 12.5 4.5" pathLength={1} />
    </svg>
  )
}

/**
 * 消息上的一个图标操作（回退、分叉）。`disabledReason` 不为空时按钮仍可聚焦，悬停和读屏说明原因；
 * 点了不执行，只用提示条说出原因（触屏没有悬停，看不到 title）。
 */
export interface MessageAction {
  onClick: () => void
  disabledReason?: string
}

function IconAction({ action, label, icon, testId }: { action: MessageAction; label: string; icon: ReactNode; testId: string }) {
  const disabled = !!action.disabledReason
  return (
    <button
      type="button"
      aria-label={label}
      title={action.disabledReason ?? label}
      aria-disabled={disabled || undefined}
      data-testid={testId}
      className={cn(messageActionClass, 'aria-disabled:opacity-40 aria-disabled:hover:bg-transparent aria-disabled:hover:text-fg-muted')}
      onClick={() => {
        if (action.disabledReason) toast.info(action.disabledReason)
        else action.onClick()
      }}
    >
      {icon}
    </button>
  )
}

/**
 * `turn_done` 那一行：「复制」和「从这里分叉」、收尾的事实（用时 · 改了几个文件），再是模型、token、费用。
 * `finish`：这个 turn 是用户看着结束的（`useLiveTurnEnd`）。只有正常完成（`completed`）的才画对勾，`animate` 时描一遍；
 * 旧 turn 和没看着结束的不画对勾，事实照常写（它们来自事件本身，打开历史时也一样可靠）。
 */
export function TurnUsage({ block, copyText, finish, fork }: { block: TurnDoneBlock; copyText?: string; finish?: 'animate' | 'still'; fork?: MessageAction }) {
  const { t } = useTranslation()
  const u = block.usage
  const facts = turnFacts(block, t)
  const parts: string[] = []
  if (u?.model) parts.push(u.model)
  if (u && (u.input_tokens != null || u.output_tokens != null)) {
    const tokens: string[] = []
    if (u.input_tokens != null) tokens.push(t('usage.input', { n: compactNumber(u.input_tokens) }))
    if (u.output_tokens != null) tokens.push(t('usage.output', { n: compactNumber(u.output_tokens) }))
    parts.push(tokens.join(' / '))
  }
  if (u?.cost_usd != null) parts.push(formatCost(u.cost_usd))
  const completed = block.reason === 'completed'
  const reason = completed ? null : t(`turn.reason.${block.reason}`)
  const check = completed && finish !== undefined
  if (parts.length === 0 && facts.length === 0 && !reason && !copyText && !check && !fork) return null
  return (
    <div className="flex min-w-0 items-center gap-2 text-xs text-fg-subtle" data-testid="turn-done">
      {copyText || fork ? (
        // 复制和分叉挨在一起：都是对这一轮做的事
        <span className="-ml-1.5 flex shrink-0 items-center">
          {copyText ? <CopyButton text={copyText} label={t('message.copyTurn')} iconOnly className="p-1.5" testId="turn-copy" /> : null}
          {fork ? <IconAction action={fork} label={t('fork.fromHere')} icon={<ForkIcon className="size-3.5" />} testId="turn-fork" /> : null}
        </span>
      ) : null}
      {check ? <FinishCheck animate={finish === 'animate'} /> : null}
      {parts.length > 0 || facts.length > 0 || reason ? (
        <p className="min-w-0 truncate" data-testid="turn-usage">
          {reason ? <span className="mr-2 font-medium text-warning">{reason}</span> : null}
          {facts.length > 0 ? (
            <span className="text-fg-muted" data-testid="turn-facts">
              {facts.join(' · ')}
            </span>
          ) : null}
          {facts.length > 0 && parts.length > 0 ? ' · ' : null}
          {parts.join(' · ')}
        </p>
      ) : null}
    </div>
  )
}

// ---- 错误 / 系统行 ----

export function ErrorView({ block, onRetry, onAllowAccountSwitch, autoUnavailable }: { block: ErrorBlock; onRetry?: () => void; /** 只用于 `account_switch_required`：确认把对话交给 agent 现在登录的账号，然后重试。 */ onAllowAccountSwitch?: () => void; /** 镜像会话还停在「自动」模式，而这个 agent 现在的模式里已经没有它。 */ autoUnavailable?: boolean }) {
  const { t, i18n } = useTranslation()
  const severity = errorSeverity(block.code)
  // 信任被关掉、或对方不再提供审查器之后，「自动」模式的镜像会话下一轮被拒绝：说明怎么办，不显示原文
  const autoRejected = autoUnavailable === true && block.code === 'invalid_settings'
  const explained = autoRejected ? t('agentError.mirror_auto_unavailable') : errorExplanation(t, i18n.language, block)
  if (severity === 'notice') {
    // 重连中、上下文被重置之类：淡色提示，不是错误，也不打断阅读（不用 alert）。窄屏上文字多了会换行，不会撑出屏幕
    return (
      <div role="status" className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 px-1 text-xs text-fg-subtle" data-testid="error-notice" data-code={block.code}>
        <span className="flex min-w-0 items-center gap-2">
          <RefreshCw className="size-3.5 shrink-0" aria-hidden />
          <span>{explained ?? block.message}</span>
        </span>
        {explained && block.message ? (
          <span className="min-w-0 max-w-full truncate opacity-70" title={block.message}>
            {block.message}
          </span>
        ) : null}
      </div>
    )
  }
  const warning = severity === 'warning'
  const extras = errorExtras(t, i18n.language, block)
  return (
    <div
      role={warning ? 'status' : 'alert'}
      className={cn('flex items-start gap-2 rounded-lg border px-3 py-2 text-sm', warning ? 'border-warning/50 bg-warning-subtle text-warning' : 'border-danger/50 bg-danger-subtle text-danger')}
      data-testid="error-block"
      data-code={block.code}
      data-severity={severity}
    >
      <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
      <div className="min-w-0 flex-1">
        <p className="font-medium">{autoRejected ? explained : block.message}</p>
        {explained && !autoRejected ? <p className="mt-0.5 text-xs" data-testid="error-explained">{explained}</p> : null}
        {extras.resets ? <p className="mt-0.5 text-xs font-medium" data-testid="error-resets">{extras.resets}</p> : null}
        {extras.modelHint ? <p className="mt-0.5 text-xs" data-testid="error-model-hint">{extras.modelHint}</p> : null}
        <p className="font-mono text-xs opacity-70">{block.code}</p>
      </div>
      {!warning && block.recoverable && onRetry ? (
        <div className="flex shrink-0 flex-col items-end gap-1.5 sm:flex-row sm:items-center">
          {block.code === 'account_switch_required' && onAllowAccountSwitch ? (
            <Button size="sm" variant="outline" onClick={onAllowAccountSwitch} data-testid="error-allow-account">
              {t('agentError.useThisAccount')}
            </Button>
          ) : null}
          <Button size="sm" variant="outline" onClick={onRetry}>
            {t('message.retry')}
          </Button>
        </div>
      ) : null}
    </div>
  )
}

/** 冲突那条消息上的两个按钮（ADR-34）：让 agent 解决 / 放弃合并。 */
export interface ConflictActions {
  busy?: boolean
  onResolve: () => void
  onAbort: () => void
}

/** `git` 事件：daemon 自己做的 git 操作，一行居中的系统提示。 */
export function GitLine({ block, conflict }: { block: GitSystemBlock; conflict?: ConflictActions }) {
  const { t } = useTranslation()
  const failed = block.action === 'worktree_failed' || block.action === 'worktree_missing'
  // 一行灰字；失败 / 要处理的（冲突、worktree 被保留）用状态色，文字本身说明了状态
  return (
    <div className="flex flex-col items-start gap-1.5" data-testid="git-event" data-action={block.action}>
      <p className={cn('max-w-full py-0.5 text-sm [overflow-wrap:anywhere]', failed ? 'text-danger' : block.action === 'sync_conflicts' || block.action === 'worktree_kept' ? 'text-warning' : 'text-fg-subtle')}>
        {gitEventText(t, block)}
      </p>
      {conflict ? (
        <div className="flex flex-wrap gap-2" data-testid="git-event-conflict-actions">
          <Button size="md" variant="outline" onClick={conflict.onResolve} disabled={conflict.busy} data-testid="git-event-resolve">
            {t('git.resolveWithAgent')}
          </Button>
          <Button size="md" variant="outline-danger" onClick={conflict.onAbort} disabled={conflict.busy} data-testid="git-event-abort">
            {t('git.abortMerge')}
          </Button>
        </div>
      ) : null}
    </div>
  )
}

export function SystemLine({ block, modelLabel, modeLabel, conflict }: { block: SystemBlock; modelLabel: (id: string) => string; modeLabel: (id: string) => string; conflict?: ConflictActions }) {
  const { t } = useTranslation()
  if (block.kind === 'git') return <GitLine block={block} conflict={conflict} />
  // 不知道上一份设置时（缓存窗口不含会话开头）不能说「已切换」，只列出当前值
  const lines = block.initial
    ? [
        t('system.current', {
          value: block.changes
            .filter((c) => c.field !== 'option')
            .map((c) => (c.field === 'model' ? modelLabel(c.to) : c.field === 'mode' ? modeLabel(c.to) : c.to))
            .join(' · '),
        }),
      ]
    : block.changes.map((c) => {
        if (c.field === 'model') return t('system.model', { value: modelLabel(c.to) })
        if (c.field === 'thinking') return t('system.thinking', { value: c.to })
        if (c.field === 'mode') return t('system.mode', { value: modeLabel(c.to) })
        return t('system.option', { id: c.id, value: c.to })
      })
  return (
    <p className="py-0.5 text-sm text-fg-subtle [overflow-wrap:anywhere]" data-testid="system-line">
      {lines.join(' · ')}
    </p>
  )
}

/**
 * turn 之间的分隔线。agent 自己开始的 turn（后台任务结束后 CLI 自己再跑的一轮，没有用户消息）
 * 在线中间加一行系统提示，让人知道这段回复不是对上一条消息的答复。
 */
export function TurnDivider({ turnId, ts, agentStarted }: { turnId?: number; ts: number; agentStarted?: boolean }) {
  const { t, i18n } = useTranslation()
  const title = `#${turnId ?? ''} · ${new Date(ts).toLocaleTimeString(i18n.language)}`
  if (agentStarted) {
    return (
      <div className="flex items-center gap-3 py-0.5 text-sm text-fg-subtle" title={title} data-testid="agent-turn-start">
        <span aria-hidden className="h-px flex-1 bg-border" />
        <span className="min-w-0 max-w-[80%] text-center [overflow-wrap:anywhere]">{t('system.agentTurn')}</span>
        <span aria-hidden className="h-px flex-1 bg-border" />
      </div>
    )
  }
  return (
    <div className="flex items-center gap-3 text-[0.6875rem] text-fg-subtle" title={title} aria-hidden>
      <span className="h-px flex-1 bg-border" />
    </div>
  )
}

