import { lazy, Suspense, useState, type ReactNode } from 'react'
import { AlertTriangle, ChevronRight, Clock, ExternalLink, HelpCircle, Lock, ShieldAlert, ShieldCheck, ShieldQuestion } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import type { PermissionOption, PermissionOptionKind, PermissionRespondParams, Question } from '@/protocol'
import { Markdown } from '@/components/Markdown'
import { isRecord } from '@/lib/guards'
import { safeHttpUrl } from '@/lib/url'
import { useNow } from '@/lib/useNow'
import { Button, type ButtonVariant } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Disclosure } from '@/ui/Disclosure'
import { Textarea } from '@/ui/Field'
import { Card, Chip } from '@/ui/Misc'
import { RecordAsRule } from '@/features/rules/ui/RecordAsRule'
import { AlwaysDoThis } from '@/features/rules/ui/AlwaysDoThis'
import { openAfterAgentAnswer } from '@/features/rules/followUp'
import type { PermissionBlock } from '../reducer'
import { diffStats, syntheticDiff, toolDescription, toolFileChanges } from '../text'
import { useSessionLocalFiles } from './localFilesContext'
import { CATEGORY_ICON } from './toolIcons'
import { ToolHead } from './ToolHead'
import { useWorkDir } from './workDirContext'
import { displayPath, sameDir } from '../displayPath'

const DiffView = lazy(() => import('./DiffView').then((m) => ({ default: m.DiffView })))

/**
 * 答复按钮的外观（DESIGN.md「按钮」：一个区域至多一个主按钮）。
 * - 第一个 `allow_once`（允许这一次 / 开始实现 / 提交回答）是主按钮；
 * - 其余选项（本次会话都允许、拒绝、跳过、继续规划）是中性的描边按钮：拒绝不是破坏性操作，不用红色；
 * - `caution`（切到危险模式、看不到补丁内容）时允许类选项保留危险的外观：主选项实心红，「本次会话都允许」红描边。
 */
export function optionVariant(kind: PermissionOptionKind, primary: boolean, caution = false): ButtonVariant {
  if (caution && optionTone(kind) === 'allow') return primary ? 'danger' : 'outline-danger'
  return primary ? 'primary' : 'outline'
}

export function optionTone(kind: PermissionOptionKind): 'allow' | 'reject' {
  return kind.startsWith('allow') ? 'allow' : 'reject'
}

export type SettledReason = 'folder_changed' | 'gone'

export interface PermissionCardProps {
  block: PermissionBlock
  /** 把 device id 翻成显示名；本机返回「你」。 */
  deviceLabel: (deviceId: string) => string
  /** `onAnswered`：答复成功之后调用（勾了「以后都这样」时才给）。 */
  onRespond?: (params: PermissionRespondParams, onAnswered?: () => void) => void
  /** 已经发出答复、等 daemon 确认中。 */
  busy?: boolean
  /**
   * 答复时 daemon 回了 `not_found`，卡片定格成说明（不再给按钮、不重试）：
   * `folder_changed`（`data.reason = project_dir_changed`）：项目目录变了，请求已被拒绝、本轮已中止；
   * `gone`（别的 `not_found`）：这个请求已经不存在。
   */
  settled?: SettledReason
  /** kind = mode_change：目标模式的显示名，以及它是不是危险模式（危险的要醒目警示）。 */
  targetMode?: { label: string; dangerous: boolean }
  /** 这个会话是从清单项派出的：「来自清单项：<标题>」那一行（`TodoOriginLink` 带 `label`，读不到那一项时它什么都不画），由调用方给。 */
  todoOrigin?: ReactNode
  /** 「记成规则」（docs/spec/daemon.md § 23.6）：给了就在答复按钮旁边多一个小按钮。它不答复请求，也不影响答复按钮。 */
  recordAsRule?: { nodeId: string; sessionId: string }
}

/** 权限卡片：三种 kind（tool / plan / question）+ mode_change / other；按钮完全由 options[] 渲染。 */
export function PermissionCard({ block, deviceLabel, onRespond, busy, targetMode, settled, todoOrigin, recordAsRule }: PermissionCardProps) {
  const { t } = useTranslation()
  const [note, setNote] = useState('')
  const [answers, setAnswers] = useState<Record<string, string | string[]>>({})
  // 「以后都这样」：只是本地的一个勾，不进答复的参数、不碰按钮的锁；答复成功之后才用得上
  const [always, setAlways] = useState(false)
  const needsNote = block.options.some((o) => o.needs_message)
  // 计划里的本地文件路径指节点上的文件（web.md § 4.6「本地文件链接」）
  const local = useSessionLocalFiles()

  if (block.resolved) {
    const { answers, message } = block.resolved
    const { text, opt, auto } = resolution(block, deviceLabel, t)
    // 问题和回答留在对话里（旧事件没记回答，只剩一行）；答复附的话（拒绝理由、跳过说明）跟在下面
    const qa = block.kind === 'question' && answers ? <AnsweredQuestions questions={block.detail.questions ?? []} answers={answers} /> : null
    const note = message ? (
      <p className="mt-1 border-l-2 border-border pl-3 text-sm whitespace-pre-wrap text-fg-muted [overflow-wrap:anywhere]" data-testid="permission-message">
        {message}
      </p>
    ) : null
    // 没写理由就拒绝、或者 daemon 自动拒绝时，agent 收到的那句话是 anycon 写的：原文跟在下面
    const reply = block.agentReply ? (
      <p className="mt-1 border-l-2 border-border pl-3 text-xs text-fg-subtle [overflow-wrap:anywhere]" data-testid="permission-agent-reply">
        {t('agentInput.permissionReply')} <span className="whitespace-pre-wrap text-fg-muted">{block.agentReply.text}</span>
      </p>
    ) : null
    return (
      <ResolvedLine block={block} testState="resolved" extra={{ 'data-option': block.resolved.optionId ?? '', 'data-by': auto ? 'daemon' : undefined }} below={qa || note || reply ? <>{qa}{note}{reply}</> : undefined}>
        {block.title} — {text}
        {opt && block.kind !== 'question' ? ` (${opt.label})` : null}
      </ResolvedLine>
    )
  }

  // 答复时 daemon 回了 not_found：说明原因，不再给按钮（不能重试同一个请求）
  if (settled) {
    return (
      <ResolvedLine block={block} testState="settled" danger={settled === 'folder_changed'} extra={{ 'data-settled': settled, role: 'status' }}>
        {block.title}
        <span data-testid="permission-settled"> — {settled === 'folder_changed' ? t('permission.deniedFolderChanged') : t('permission.requestGone')}</span>
      </ResolvedLine>
    )
  }

  if (!onRespond) return <ResolvedLine block={block} testState="settled" extra={{}}>{block.title}</ResolvedLine>

  const isQuestion = block.kind === 'question'
  // 问答卡片上 allow 类选项（adapter 给的「Submit answers」）就是提交按钮：带上 answers，答完才能点
  const submitsAnswers = (opt: PermissionOption): boolean => isQuestion && optionTone(opt.kind) === 'allow'

  const questions = block.detail.questions ?? []
  // 提交时只带回答了的题：可选的题留空（或填了又清掉）就不出现在 answers 里，不当作空答案发出去
  const given = (q: Question): boolean => {
    const a = answers[q.id]
    return Array.isArray(a) ? a.length > 0 : !!a?.trim()
  }
  const submitted = (): Record<string, string | string[]> => Object.fromEntries(Object.entries(answers).filter(([id]) => questions.some((q) => q.id === id && given(q))))
  const complete = questions.every((q) => q.optional || given(q))

  // 勾了「以后都这样」、提交的是回答（不是跳过 / 拒绝）：答复成功之后打开「记成规则」的编辑框
  const afterAnswer = (): (() => void) | undefined => {
    if (!always || !recordAsRule) return undefined
    const snapshot = submitted()
    return () => openAfterAgentAnswer(recordAsRule.nodeId, recordAsRule.sessionId, block, snapshot)
  }
  // 没勾「以后都这样」时和以前一样只带一个参数
  const send = (params: PermissionRespondParams, after: (() => void) | undefined): void => (after ? onRespond(params, after) : onRespond(params))
  const respond = (opt: PermissionOption): void => {
    send(
      {
        request_id: block.requestId,
        option_id: opt.id,
        message: opt.needs_message && note.trim() ? note.trim() : undefined,
        answers: submitsAnswers(opt) ? submitted() : undefined,
      },
      submitsAnswers(opt) ? afterAnswer() : undefined,
    )
  }
  // adapter 没给 allow 类选项时才用自带的提交按钮，否则会出现两个「Submit answers」
  const ownSubmit = isQuestion && !block.options.some(submitsAnswers)
  // 主按钮：第一个「允许这一次」类的选项（自带的提交按钮在时是它）
  const primaryId = block.options.find((o) => o.kind === 'allow_once')?.id

  const danger = block.kind === 'mode_change' && !!targetMode?.dangerous
  // 补丁内容未知（Codex 的审批请求先于对应的 item 到达）：看不到它会改什么，批准要格外小心
  const unknown = block.kind === 'tool' && isRecord(block.detail.tool?.input) && block.detail.tool.input.contentUnknown === true
  const caution = danger || unknown
  const HeaderIcon = danger ? ShieldAlert : block.kind === 'tool' && block.detail.tool ? CATEGORY_ICON[block.detail.tool.category] : block.kind === 'question' ? HelpCircle : block.kind === 'plan' ? ShieldQuestion : Lock

  return (
    <div data-testid="permission-card" data-state="pending" data-kind={block.kind} data-request={block.requestId} data-danger={danger ? 'true' : undefined} data-unknown-content={unknown ? 'true' : undefined}>
      <Card tone={caution ? 'danger' : 'warning'} className={cn('overflow-hidden', caution && 'bg-danger-subtle/40')}>
        <div className="space-y-3 p-3">
        <div className="flex items-start gap-2">
          <HeaderIcon className={cn('mt-0.5 size-4 shrink-0', danger ? 'text-danger' : 'text-warning')} aria-hidden />
          <div className="min-w-0 flex-1">
            {/*
              补丁内容未知时只有标题说得清要做什么（还可能顺带放开一个目录的写权限）：照原样显示标题。
              shell 命令没有说明时也用原来的标题：命令全文就在下面的 `$ …` 框里，标题再写一遍是重复
            */}
            {block.kind === 'tool' && block.detail.tool && !unknown && !(block.detail.tool.category === 'shell' && !toolDescription({ input: block.detail.tool.input, detail: block.detail.tool.detail })) ? (
              // 和对话里的工具行一样是「动词 · 对象」；标题可能很长（多文件补丁带着几个绝对路径）：窄屏上折行，不撑出屏幕
              <p className="text-sm font-semibold" data-testid="permission-head">
                <ToolHead wrap tool={{ category: block.detail.tool.category, name: block.detail.tool.tool, title: block.title, input: block.detail.tool.input, detail: block.detail.tool.detail }} />
              </p>
            ) : (
              // 标题可能很长：窄屏上折行，不撑出屏幕
              <p className="text-sm font-semibold [overflow-wrap:anywhere]">{block.title}</p>
            )}
            {block.kind === 'tool' ? <ToolSummary block={block} unknownContent={unknown} /> : null}
          </div>
          <Chip tone={danger ? 'danger' : 'warning'}>{danger ? t('permission.dangerous') : t('permission.waiting')}</Chip>
        </div>
        {todoOrigin}
        {block.expiresAtMs ? <ExpiryNote at={block.expiresAtMs} /> : null}
        {unknown ? (
          <p className="flex items-start gap-2 rounded-md border border-danger/40 bg-danger-subtle px-2.5 py-2 text-sm font-medium text-danger" role="alert" data-testid="permission-unknown-content">
            <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
            {t('permission.contentUnknown')}
          </p>
        ) : null}

        {block.kind === 'plan' && block.detail.text ? (
          <div className="max-h-96 overflow-y-auto rounded-md border border-border bg-bg p-3" data-testid="permission-plan">
            <Markdown text={block.detail.text} local={local} />
          </div>
        ) : null}
        {block.kind === 'other' || block.kind === 'mode_change' ? (
          <p className="text-sm text-fg-muted">{block.detail.text ?? (block.detail.mode ? t('permission.modeChange', { mode: targetMode?.label ?? block.detail.mode }) : '')}</p>
        ) : null}
        {block.kind === 'other' && block.detail.url ? <LinkRow url={block.detail.url} /> : null}
        {danger ? (
          <p className="flex items-start gap-2 rounded-md border border-danger/40 bg-danger-subtle px-2.5 py-2 text-sm font-medium text-danger" role="alert" data-testid="permission-danger">
            <ShieldAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
            {t('permission.dangerousWarning', { mode: targetMode?.label ?? block.detail.mode ?? '' })}
          </p>
        ) : null}

        {block.kind === 'question' ? (
          <div className="space-y-4" data-testid="permission-questions">
            {questions.map((q) => (
              <fieldset key={q.id} className="space-y-2">
                <legend className="text-sm font-medium">
                  {q.text}
                  {q.optional ? (
                    <span className="ml-1.5 text-xs font-normal text-fg-subtle" data-testid="question-optional">
                      {t('permission.optional')}
                    </span>
                  ) : null}
                </legend>
                {(q.choices ?? []).map((c) => {
                  const cur = answers[q.id]
                  const checked = q.multi ? Array.isArray(cur) && cur.includes(c.id) : cur === c.id
                  return (
                    <label key={c.id} className="flex cursor-pointer items-center gap-2 text-sm">
                      <input
                        type={q.multi ? 'checkbox' : 'radio'}
                        name={`${block.requestId}-${q.id}`}
                        checked={checked}
                        onChange={() =>
                          setAnswers((a) => {
                            if (!q.multi) return { ...a, [q.id]: c.id }
                            const arr = Array.isArray(a[q.id]) ? (a[q.id] as string[]) : []
                            return { ...a, [q.id]: arr.includes(c.id) ? arr.filter((x) => x !== c.id) : [...arr, c.id] }
                          })
                        }
                        className="size-4 accent-[var(--accent)]"
                      />
                      {c.label}
                    </label>
                  )
                })}
                {q.optional && (q.choices ?? []).length > 0 && given(q) ? (
                  // 单选一旦选了就取消不掉：可选的题给一个清除入口
                  <button type="button" className="text-xs text-fg-subtle underline-offset-2 hover:text-fg-muted hover:underline" onClick={() => setAnswers((a) => Object.fromEntries(Object.entries(a).filter(([id]) => id !== q.id)))} data-testid="question-clear">
                    {t('permission.clearAnswer')}
                  </button>
                ) : null}
                {q.free_text ? (
                  <Textarea
                    rows={2}
                    aria-label={q.text}
                    placeholder={t('permission.freeText')}
                    value={typeof answers[q.id] === 'string' && !(q.choices ?? []).some((c) => c.id === answers[q.id]) ? (answers[q.id] as string) : ''}
                    onChange={(e) => setAnswers((a) => ({ ...a, [q.id]: e.target.value }))}
                  />
                ) : null}
              </fieldset>
            ))}
          </div>
        ) : null}

        {needsNote ? <Textarea rows={2} value={note} onChange={(e) => setNote(e.target.value)} placeholder={t('permission.notePlaceholder')} aria-label={t('permission.note')} data-testid="permission-note" /> : null}

        <div className="flex flex-wrap items-center gap-2">
          {ownSubmit ? (
            <Button variant="primary" size="sm" disabled={busy || !complete} onClick={() => send({ request_id: block.requestId, answers: submitted() }, afterAnswer())} data-testid="permission-submit-answers">
              {t('permission.submitAnswers')}
            </Button>
          ) : null}
          {block.options.map((o) => (
            <Button
              key={o.id}
              size="sm"
              variant={optionVariant(o.kind, o.id === primaryId, caution)}
              disabled={busy || (submitsAnswers(o) && !complete)}
              onClick={() => respond(o)}
              data-testid={`permission-option-${o.id}`}
              data-kind={o.kind}
            >
              {o.label}
            </Button>
          ))}
          {recordAsRule && isQuestion ? <AlwaysDoThis nodeId={recordAsRule.nodeId} checked={always} onChange={setAlways} /> : null}
          {/* 「记成规则」是低频的旁支：靠这一行的末尾，和答复按钮隔开 */}
          {recordAsRule ? (
            <div className="ml-auto">
              <RecordAsRule nodeId={recordAsRule.nodeId} sessionId={recordAsRule.sessionId} block={block} answers={answers} />
            </div>
          ) : null}
        </div>
        </div>
      </Card>
    </div>
  )
}

/**
 * 要用户在浏览器里打开的链接（MCP server 的 URL 模式授权，`detail.url`）：显示完整的 URL（不截断，让人看得清要去哪），
 * 只对 http(s) 提供「打开」；别的协议只当文字显示。打开本身不答复请求，用户回来点确认。
 */
function LinkRow({ url }: { url: string }) {
  const { t } = useTranslation()
  const href = safeHttpUrl(url)
  return (
    <div className="space-y-1" data-testid="permission-link">
      <div className="flex items-start gap-2 rounded-md border border-border bg-bg-muted px-2.5 py-1.5">
        <code className="min-w-0 flex-1 font-mono text-[0.8125rem] whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="permission-link-url">
          {url}
        </code>
        {href ? (
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            aria-label={t('permission.openLinkLabel')}
            className="inline-flex h-control-sm shrink-0 select-none items-center gap-1.5 rounded-md border border-border-strong px-3 text-control-sm font-medium whitespace-nowrap text-fg transition-colors hover:bg-bg-hover"
            data-testid="permission-link-open"
          >
            <ExternalLink className="size-3.5" aria-hidden />
            {t('permission.openLink')}
          </a>
        ) : null}
      </div>
      {href ? null : (
        <p className="text-xs text-fg-subtle" data-testid="permission-link-blocked">
          {t('permission.linkNotOpenable')}
        </p>
      )}
    </div>
  )
}

/** 请求的截止时间（`expires_at_ms`）：倒计时，过期后提示（daemon 会按超时处理）。 */
function ExpiryNote({ at }: { at: number }) {
  const { t } = useTranslation()
  const now = useNow(1000)
  const left = Math.max(0, Math.ceil((at - now) / 1000))
  return (
    <p className={cn('flex items-center gap-1.5 text-xs', left > 0 ? 'text-fg-subtle' : 'text-danger')} data-testid="permission-expiry" data-expired={left === 0 ? 'true' : undefined}>
      <Clock className="size-3" aria-hidden />
      {left > 0 ? t('permission.expiresIn', { time: `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}` }) : t('permission.expired')}
    </p>
  )
}

/**
 * 已经答复（或作废）的请求：收成一行灰字「标题 — 已由 X 允许（选项）›」，不再是卡片；有工具详情时点开看命令 / diff。
 * 允许 / 拒绝写在文字里，不靠颜色和图标；项目目录变了被拒绝的（turn 被中止）用红字。
 * 作废的（`settled`）只是一行字，没有任何按钮（同一个请求不能再答复）。
 * `below`：一直显示在这一行下面的内容（问题和回答、答复附的话）。
 */
/**
 * 已答复的请求「谁、怎么答的」：daemon 自己答复的（规则自动允许、目录变了自动拒绝、超时、取消）不是某台设备，
 * 也不能把原始的 "daemon" 当设备名显示。
 */
function resolution(block: PermissionBlock, deviceLabel: (deviceId: string) => string, t: TFunction): { text: string; opt: PermissionOption | undefined; auto: boolean } {
  const resolved = block.resolved
  const opt = block.options.find((o) => o.id === resolved?.optionId)
  const allowed = opt ? optionTone(opt.kind) === 'allow' : true
  const who = deviceLabel(resolved?.byDevice ?? '')
  const auto = resolved?.byDevice === 'daemon'
  const text = auto
    ? block.kind === 'question' || !opt
      ? t('permission.resolvedAuto')
      : allowed
        ? t('permission.allowedAuto')
        : t('permission.deniedAuto')
    : block.kind === 'question'
      ? t(allowed ? 'permission.answeredBy' : 'permission.skippedBy', { device: who })
      : opt
        ? t(allowed ? 'permission.allowedBy' : 'permission.deniedBy', { device: who })
        : t('permission.resolvedBy', { device: who })
  return { text, opt, auto }
}

/** 并进工具行的审批（`pairApprovals`）：原来那一行审批记录的块和把设备 id 翻成显示名的函数。 */
export interface MergedApproval {
  block: PermissionBlock
  deviceLabel: (deviceId: string) => string
}

/** 整句：「已由 你 允许（本次会话都允许）」。 */
function approvalSentence({ block, deviceLabel }: MergedApproval, t: TFunction): string {
  const { text, opt } = resolution(block, deviceLabel, t)
  return opt ? `${text} (${opt.label})` : text
}

/**
 * 工具行末尾的小标记：盾牌 + 「已允许」；「本次会话都允许」「规则自动允许」各有各的说法。悬停看整句；读屏读整句
 * （短词对读屏隐藏，整句放在 sr-only 里）。沿用原来那一行的 `data-testid="permission-card"` 和 `data-option` / `data-by`。
 */
export function ApprovalBadge({ approval }: { approval: MergedApproval }) {
  const { t } = useTranslation()
  const { block } = approval
  const { opt, auto } = resolution(block, approval.deviceLabel, t)
  const short = auto ? t('permission.badge.auto') : opt?.kind === 'allow_always' ? t('permission.badge.session') : t('permission.badge.allowed')
  const sentence = approvalSentence(approval, t)
  return (
    <span className="flex shrink-0 items-center gap-1 text-xs" title={sentence} data-testid="permission-card" data-state="resolved" data-option={block.resolved?.optionId ?? ''} data-by={auto ? 'daemon' : undefined}>
      <ShieldCheck className="size-3.5" aria-hidden />
      <span aria-hidden>{short}</span>
      <span className="sr-only">{sentence}</span>
    </span>
  )
}

/** 工具行展开后输出上面的第一行：整句，后面跟答复附的话。 */
export function ApprovalNote({ approval }: { approval: MergedApproval }) {
  const { t } = useTranslation()
  const message = approval.block.resolved?.message
  return (
    <div className="text-sm text-fg-muted" data-testid="tool-approval">
      <p className="flex items-center gap-1.5">
        <ShieldCheck className="size-3.5 shrink-0" aria-hidden />
        {approvalSentence(approval, t)}
      </p>
      {message ? (
        <p className="mt-1 border-l-2 border-border pl-3 whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="permission-message">
          {message}
        </p>
      ) : null}
    </div>
  )
}

function ResolvedLine({ block, testState, danger, extra, below, children }: { block: PermissionBlock; testState: 'resolved' | 'settled'; danger?: boolean; extra: Record<string, string | undefined>; below?: ReactNode; children: ReactNode }) {
  const [open, setOpen] = useState(false)
  const hasDetail = testState === 'resolved' && !!block.detail.tool
  if (!hasDetail) {
    const line = cn('py-0.5 text-sm [overflow-wrap:anywhere]', danger ? 'text-danger' : 'text-fg-muted')
    if (!below) {
      return (
        <p className={line} data-testid="permission-card" data-state={testState} {...extra}>
          {children}
        </p>
      )
    }
    return (
      <div className="text-sm" data-testid="permission-card" data-state={testState} {...extra}>
        <p className={line}>{children}</p>
        {below}
      </div>
    )
  }
  return (
    <div className="text-sm" data-testid="permission-card" data-state={testState} {...extra}>
      <button type="button" className={cn('flex max-w-full items-center gap-1.5 py-0.5 text-left', danger ? 'text-danger' : 'text-fg-muted hover:text-fg')} aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <span className="min-w-0 truncate">{children}</span>
        <ChevronRight className={cn('size-3.5 shrink-0 transition-transform', open && 'rotate-90')} aria-hidden />
      </button>
      {below}
      {open ? (
        <div className="mt-1 rounded-lg border border-border p-2.5">
          <ToolSummary block={block} />
        </div>
      ) : null}
    </div>
  )
}

/**
 * 已回答的提问：每道题下面是设备给的回答（选项 id 换成显示名，多选用逗号连接，自由输入的文字原样）。
 * 没答的题写「未回答」。
 */
function AnsweredQuestions({ questions, answers }: { questions: Question[]; answers: Record<string, string | string[]> }) {
  const { t } = useTranslation()
  const label = (q: Question, id: string): string => q.choices?.find((c) => c.id === id)?.label ?? id
  return (
    <dl className="mt-1 space-y-2 border-l-2 border-border pl-3" data-testid="permission-answers">
      {questions.map((q) => {
        const a = answers[q.id]
        const text = (Array.isArray(a) ? a.map((x) => label(q, x)).join(', ') : a ? label(q, a) : '').trim()
        return (
          <div key={q.id} data-testid="permission-answer" data-question={q.id}>
            <dt className="text-fg-subtle [overflow-wrap:anywhere]">{q.text}</dt>
            <dd className={cn('whitespace-pre-wrap [overflow-wrap:anywhere]', text ? 'text-fg' : 'text-fg-subtle')}>{text || t('permission.noAnswer')}</dd>
          </div>
        )
      })}
    </dl>
  )
}

function ToolSummary({ block, unknownContent }: { block: PermissionBlock; unknownContent?: boolean }) {
  const { t } = useTranslation()
  const workDir = useWorkDir()
  const tool = block.detail.tool
  if (!tool) return null
  const d = tool.detail
  // 一次改多个文件（Codex fileChange）：列出全部路径，不只第一个
  const files = toolFileChanges({ input: tool.input, detail: d })
  // 补丁内容未知时没有命令 / 路径可显示：不拿说明（多段文字）当「命令」，说明单独作为 reason 显示
  const headline = unknownContent ? null : files.length > 1 ? files.map((f) => f.path).join('\n') : (d?.command ?? d?.path ?? d?.url ?? d?.query ?? d?.description ?? tool.tool)
  const reason = block.detail.text ?? (d?.description && d.description !== headline ? d.description : null)
  const diff = tool.category === 'file_edit' ? syntheticDiff({ input: tool.input, detail: d }) : null
  const stats = diff ? diffStats(diff) : null
  const cwd = tool.cwd && !sameDir(tool.cwd, workDir) ? displayPath(tool.cwd, workDir) : null
  return (
    <div className="mt-1 space-y-1.5">
      {headline !== null ? (
        <pre className="scroll-thin max-h-40 overflow-auto rounded-md bg-bg-muted px-2.5 py-1.5 font-mono text-[0.8125rem] whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="permission-command">
          {tool.category === 'shell' ? '$ ' : ''}
          {headline}
        </pre>
      ) : null}
      {/* 为什么要这次操作（Codex 的审批请求带 reason；Bash 的 description 同理） */}
      {reason ? (
        // 说明可能是多段多行（reason、路径清单 `- edit …`、grantRoot 说明，空行隔开）：保留换行，长行在窄屏上折行
        <p className="text-xs whitespace-pre-wrap text-fg-muted [overflow-wrap:anywhere]" data-testid="permission-reason">
          {reason}
        </p>
      ) : null}
      {/* 就在会话的工作目录里跑时不说；别的目录按工具行的规则显示（工作目录里的相对、外面的 `~` 开头），长路径在任意位置断行 */}
      {cwd ? (
        <p className="font-mono text-xs text-fg-subtle [overflow-wrap:anywhere]" title={cwd.full} data-testid="permission-cwd">
          {t('permission.cwd', { cwd: cwd.dir + cwd.name })}
        </p>
      ) : null}
      <Disclosure
        className="text-xs"
        title={
          <>
            {t('permission.details')}
            {stats ? (
              <span className="ml-1 font-mono">
                <span className="text-success">+{stats.added}</span> <span className="text-danger">−{stats.removed}</span>
              </span>
            ) : null}
          </>
        }
        contentClassName="overflow-hidden rounded-md border border-border bg-bg"
      >
        {diff ? (
          <Suspense fallback={null}>
            <DiffView diff={diff} />
          </Suspense>
        ) : null}
        {/* 自己滚动的框：可聚焦、带名字，键盘能滚；外框 overflow-hidden，焦点环画在里面 */}
        <pre tabIndex={0} role="region" aria-label={t('tool.input')} className="scroll-thin max-h-60 overflow-auto p-2 font-mono text-xs focus-visible:-outline-offset-2">
          {JSON.stringify(tool.input, null, 2)}
        </pre>
      </Disclosure>
    </div>
  )
}

