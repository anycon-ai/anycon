import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useVirtualizer } from '@tanstack/react-virtual'
import { ArrowDown, Loader2 } from 'lucide-react'
import { Collapsible } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import type { PermissionRespondParams } from '@/protocol'
import type { PendingMessage } from '@/stores/drafts'
import { scrollBehavior } from '@/lib/motion'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import type { EnoughOlder } from '../actions'
import { errorSeverity } from '../errors'
import { buildView, latestSyncBlock, type ActivityInfo, type Block, type PermissionBlock, type UserBlock } from '../reducer'
import { pairApprovals } from '../approvals'
import type { LiveFinish } from '../liveTurn'
import { subagentState, toolTree } from '../subagents'
import { planSteps, summarizeSteps, type StepInfo } from '../steps'
import { AssistantMessage, ErrorView, PendingBubble, PlanCard, SystemLine, ThinkingView, ToolNode, TurnDivider, TurnUsage, UserBubble, type ConflictActions } from './Messages'
import { ActivityLine, NoticeLine } from './Notices'
import { AgentInputLine } from './AgentInput'
import { inRewind, rewoundRanges } from '../rewind'
import { PermissionCard, type SettledReason } from './PermissionCard'
import { LiveSteps, StepGroup, StepGroupsContext, type StepGroupsState } from './StepGroup'
import { TaskLiveContext, TaskPanel } from './Tasks'

/** 超过这个行数才启用虚拟化；更短的会话全部渲染（更稳，E2E 也更好查）。 */
export const VIRTUALIZE_THRESHOLD = 80
const FOLLOW_THRESHOLD_PX = 96
/** 离顶部不到这么远就自动加载更早的消息。 */
const LOAD_OLDER_PX = 120
/** 往前加载一次至少多出这么多行（一屏多一点的工具行），不够就接着翻页：一页可能全是同一个任务的进度，或者都收进一行摘要。 */
export const OLDER_ROWS = 20
/** 点按钮加载之后，原来最上面的内容留在视口底部露出这么高，接得上刚才读到的地方。 */
const REVEAL_OVERLAP_PX = 96

export interface MessageListProps {
  /** 拉历史里图片附件用的节点（`blob.get`）；不给就只能显示缓存里有的。 */
  nodeId?: string
  /** 这个会话是从哪一项清单派出的：到那一项的链接，权限卡片上写明（会话页给）。 */
  todoOrigin?: ReactNode
  /** 这个会话的 id：权限卡片上的「记成规则」用它当出处（和 `nodeId` 一起给才有）。 */
  sessionId?: string
  blocks: Block[]
  readOnly?: boolean
  onRewind?: (block: UserBlock) => void
  onRestoreRewound?: (messageId: string) => void
  rewindDisabledReason?: string
  /**
   * 每一轮末尾复制按钮旁边的「从这里分叉」：最后一轮是 `undefined`（源会话末尾），更早的轮次是那一轮的 `turn_id`
   * （`session.fork` 的 `at_turn`）。不给就没有这个按钮；已回退的轮次在折叠里，也没有。
   */
  onFork?: (atTurn: number | undefined) => void
  /** 节点支持从更早的轮次分叉（`capabilities.session_fork_at_turn`）；不支持时只有最后一轮有分叉按钮。 */
  forkAtTurn?: boolean
  forkDisabledReason?: string
  pending: PendingMessage[]
  hasMoreOlder: boolean
  /** 已加载的最早事件。合并后的首行不一定能反映翻页进度。 */
  oldestSeq?: number
  loadingOlder: boolean
  /** 往前加载一批，拉到 `enough` 为止，一次性并进 `blocks`。 */
  onLoadOlder: (enough: EnoughOlder) => void
  deviceLabel: (deviceId: string) => string
  respondingIds: ReadonlySet<string>
  /** 答复时 daemon 回了 `not_found` 的请求（id → 原因）：卡片显示说明、不再给按钮。 */
  settledIds?: ReadonlyMap<string, SettledReason>
  onRespond?: (params: PermissionRespondParams, onAnswered?: () => void) => void
  onRetryPending: (messageId: string) => void
  onEditPending: (messageId: string) => void
  onDeletePending: (messageId: string) => void
  modelLabel: (id: string) => string
  modeLabel: (id: string) => string
  /** 镜像会话还停在「自动」模式，而 agent 现在的模式里没有它：`invalid_settings` 错误按这个原因说明。 */
  autoUnavailable?: boolean
  /** 权限模式 id 是不是危险模式（mode_change 请求据此醒目警示）。 */
  isDangerousMode?: (id: string) => boolean
  onRetryTurn?: () => void
  /** 错误是 `account_switch_required` 时的「用现在的账号继续」：确认之后重试。和 `onRetryTurn` 给在同一条错误上。 */
  onAllowAccountSwitch?: () => void
  /**
   * 「可能没有送达」的用户消息上的「重发」：用新的 `message_id` 再发一遍同样的内容和附件引用。不给（离线、已归档）就只显示提示。
   * 不会自动重发，由用户决定。
   */
  onResendMessage?: (block: UserBlock) => void
  /** 已经重发过的原消息 id（按钮换成「已重发」，免得点两次）。 */
  resentMessageIds?: ReadonlySet<string>
  /** 消息流最底下的临时状态（重试 API、压缩上下文）。调用方只在会话还在跑时给。 */
  activity?: ActivityInfo | null
  /** 会话里的后台任务还可能有进展（主 agent 在跑，或 daemon 报还有后台任务）。不可能时，停在「运行中」的任务显示成「已停止」。默认 true。 */
  tasksLive?: boolean
  /** 滚动到某个权限请求（信息面板里点「待审批」）。 */
  scrollToRequest?: string | null
  /**
   * 搜索命中：滚到这个 seq 所在的那条消息并短暂高亮（命中的 seq 可以落在一个块的中间，见 `focusRowIndex`）。
   * 会话已经加载到那里了才给；处理完（不管找没找到）调 `onFocused`，调用方据此清掉它。
   */
  focusSeq?: number | null
  onFocused?: () => void
  /** 正在为 `focusSeq` 往前加载历史：盖一层转圈，别让人以为卡住了。 */
  finding?: boolean
  /** 底部压着手机上收起的输入框（右下角的「＋」浮动按钮，ADR-81）：内容底部留出它的高度，「↓」浮标挪到它上面。 */
  bottomInset?: boolean
  /**
   * 冲突那条 `git` 事件上的按钮（ADR-34）。只给最近一次同步的冲突，而且 `merging` 不是 false（合并确实还停在中途，
   * 或者还不知道）时才显示。
   */
  git?: { merging?: boolean; busy?: boolean; onResolve: () => void; onAbort: () => void }
  /** 用户看着时实时结束的那个 turn（`useLiveTurnEnd`）：它的收尾行画对勾，`animate` 时描一遍。 */
  liveFinish?: LiveFinish | null
  /** 这一轮还在进行：排在最后的那段连续步骤只露出最近 3 步，不收成摘要（`steps.ts`）。 */
  running?: boolean
}

/**
 * `line`：一行灰字的块（思考、工具、系统提示、答复过的审批）。连着的几行之间只留很小的间距，像一张列表。`seq`：产生这一行的块的第一个事件的 seq。
 * `step`：思考行、工具行（一段连续步骤里的一行，见 `steps.ts`）。
 */
type Row = { key: string; node: ReactNode; line?: boolean; seq?: number; lastStepSeq?: number; step?: StepInfo }

/** 消息流那一层读的外观设置：传给 `buildRows`（它不是组件，不能自己读 store）。 */
interface RowOptions {
  thinkingHidden: boolean
  /** 「工具步骤：全部显示」：不分组。 */
  allSteps: boolean
}

/**
 * 把连续步骤按 `planSteps` 收起来：结束的长段换成一行摘要，进行中的那段把较早的收进「前面还有 N 步」。
 * 摘要行的 key 是这一段第一行的 key 加前缀，展开状态按它记；`focusSeq` 落在这一段里时自动展开。
 */
function groupSteps(rows: Row[], live: boolean, opts: RowOptions, focusSeq: number | null | undefined): Row[] {
  const plan = planSteps(rows.map((r) => r.step), { liveTail: live, all: opts.allSteps })
  const contains = (indices: number[]): boolean => {
    if (focusSeq == null) return false
    const first = rows[indices[0]!]!.seq
    const next = rows[indices.at(-1)! + 1]?.seq
    return first !== undefined && first <= focusSeq && (next === undefined || focusSeq < next)
  }
  return plan.map((item): Row => {
    if (item.type === 'row') return rows[item.index]!
    if (item.type === 'summary') {
      const first = rows[item.indices[0]!]!
      const id = `steps-${first.key}`
      const items = item.indices.map((i) => rows[i]!)
      return { key: id, seq: first.seq, lastStepSeq: items.at(-1)?.seq, line: true, node: <StepGroup id={id} summary={summarizeSteps(items.map((r) => r.step!))} items={items} focus={contains(item.indices)} /> }
    }
    const indices = [...item.hidden, ...item.shown].sort((a, b) => a - b)
    const first = rows[indices[0]!]!
    const id = `steps-${first.key}`
    const hidden = new Set(item.hidden)
    const items = indices.map((i) => ({ ...rows[i]!, hidden: hidden.has(i) }))
    return { key: id, seq: first.seq, lastStepSeq: items.at(-1)?.seq, line: true, node: <LiveSteps id={id} items={items} hidden={item.hidden.length} focus={contains(item.hidden)} /> }
  })
}

/** 定位后高亮多久（和 index.css 里 `.search-flash` 的动画时长一致）。 */
const FLASH_MS = 2200

/**
 * 搜索命中的 seq 落在哪一行：起点不晚于它的最后一个块。`session.search` 给的 seq 是被索引那段文字开始处的事件：
 * 用户消息就是那条消息的 seq，assistant 文字是一个块里某一段的第一个 `text_delta`（长文字每 32 KiB 切一段索引），
 * 所以不一定恰好等于某个块的起点。找不到（它比已加载的最早的块还早）返回 -1。
 */
export function focusRowIndex(rows: ReadonlyArray<{ seq?: number }>, seq: number): number {
  let best = -1
  rows.forEach((r, i) => {
    if (r.seq !== undefined && r.seq <= seq && (best < 0 || r.seq >= (rows[best]!.seq ?? 0))) best = i
  })
  return best
}

/** 这一行下面的间距：后面紧跟着另一行灰字时收紧，其余用消息间距。 */
function rowGap(rows: Row[], i: number): string {
  return rows[i]?.line && rows[i + 1]?.line ? 'pb-1' : 'pb-[var(--msg-gap)]'
}

/** 「重试」只给最后一个 recoverable 错误，且它之后还没有新的用户消息（更早的错误已经过去了）。 */
export function retryableErrorKey(blocks: Block[]): string | null {
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i]!
    if (b.type === 'user') return null
    if (b.type === 'error') {
      // 重连中 / 被拒绝的请求只是提示，不是「这一轮失败了」：不挡住更早的错误，也自己不给重试
      if (errorSeverity(b.code) !== 'error') continue
      return b.recoverable ? b.key : null
    }
  }
  return null
}

function RewoundRows({ count, rows, focus, restoreAction }: { count: number; rows: Row[]; focus: boolean; restoreAction?: ReactNode }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(focus)
  useEffect(() => { if (focus) setOpen(true) }, [focus])
  return (
    <Collapsible.Root open={open} onOpenChange={setOpen} className="rounded-md border border-dashed border-border bg-bg-muted/50" data-testid="rewound-history">
      <div className="flex items-center justify-between gap-2">
        <Collapsible.Trigger asChild>
          <Button variant="ghost" size="sm" className="grow justify-start">{t('rewind.folded', { count })}</Button>
        </Collapsible.Trigger>
        {restoreAction}
      </div>
      <Collapsible.Content className="space-y-2 border-t border-border p-3 opacity-80">
        <TaskLiveContext.Provider value={false}>
          {rows.map((row) => <div key={row.key}>{row.node}</div>)}
        </TaskLiveContext.Provider>
      </Collapsible.Content>
    </Collapsible.Root>
  )
}

function buildRows(p: MessageListProps, t: ReturnType<typeof useTranslation>['t'], opts: RowOptions): Row[] {
  let rows: Row[] = []
  // 错误行的重试发送最后一条用户消息。它已在气泡里有重发入口时，只保留气泡上的入口。
  const lastUser = p.blocks.findLast((b) => b.type === 'user')
  // 「自动」模式不可用的说明只给最新的一条错误：更早的 invalid_settings 另有原因
  const latestErrorKey = p.autoUnavailable ? p.blocks.findLast((b) => b.type === 'error')?.key : undefined
  const retryKey = p.onRetryTurn && !(p.onResendMessage && lastUser?.deliveryUncertain) ? retryableErrorKey(p.blocks) : null
  const latestSync = p.git ? latestSyncBlock(p.blocks) : null
  // 子 agent 内部的调用收进它的块里，不单独成行（几个子 agent 并行时不再交错成一串）
  const ranges = rewoundRanges(p.blocks)
  const archivedBlocks = new Map<number, Block[]>()
  const visible: Block[] = []
  let rangeIndex = 0
  for (const block of p.blocks) {
    while (rangeIndex < ranges.length && ranges[rangeIndex]!.seq <= block.seq) rangeIndex++
    const range = ranges[rangeIndex]
    if (range && inRewind(range, block.seq, block.type === 'user')) {
      const folded = archivedBlocks.get(range.seq) ?? []
      folded.push(block)
      archivedBlocks.set(range.seq, folded)
    } else {
      visible.push(block)
    }
  }
  const turnMessages = new Set(visible.flatMap((b) => b.type === 'turn_start' && b.messageId ? [b.messageId] : []))
  // 最后一轮从源会话末尾分叉（和「⋯」菜单里的「分叉」一样），更早的轮次带 `at_turn`
  const lastDone = visible.findLast((b) => b.type === 'turn_done')
  const tree = toolTree(visible)
  // 已允许的工具审批并进它批准的那次调用（approvals.ts）：审批自己不再单独一行
  const approvalOf = new Map<string, PermissionBlock>()
  const merged = new Set<string>()
  const byKey = new Map(visible.map((b): [string, Block] => [b.key, b]))
  for (const [permKey, toolKey] of pairApprovals(visible)) {
    const pb = byKey.get(permKey)
    if (pb?.type !== 'permission') continue
    approvalOf.set(toolKey, pb)
    merged.add(permKey)
  }
  // 这一轮 agent 说的全部文字：turn_done 那一行的「复制」用
  let turnText: string[] = []
  for (const b of visible) {
    const start = rows.length
    switch (b.type) {
      case 'rewind': {
        if (b.scope === 'files') {
          rows.push({ key: b.key, node: <div className="text-sm text-fg-muted">{t('rewind.filesRestored')}</div>, line: true })
        } else if (b.scope === 'conversation' || b.scope === 'both') {
          const historical = (archivedBlocks.get(b.seq) ?? []).filter((block) => block.type !== 'rewind' || block.scope === 'files')
          const folded = buildRows({
            ...p, blocks: historical, pending: [], readOnly: true, sessionId: undefined, onRespond: undefined,
            onRewind: undefined, onRestoreRewound: undefined, onResendMessage: undefined, onRetryTurn: undefined, onAllowAccountSwitch: undefined, onFork: undefined, activity: null, git: undefined,
            liveFinish: null, running: false,
          }, t, opts)
          const focusedUser = historical.some((block) => block.type === 'user' && block.seq === p.focusSeq)
          const focus = p.focusSeq != null && (focusedUser || inRewind(b, p.focusSeq, false))
          const restoreAction = b === ranges.at(-1) && p.onRestoreRewound ? (
            <div className="flex items-center gap-2 text-xs text-fg-muted">
              <Button variant="ghost" size="sm" disabled={!!p.rewindDisabledReason} onClick={() => p.onRestoreRewound?.(b.messageId)}>
                {t('rewind.restoreAction')}
              </Button>
              {p.rewindDisabledReason ? <span>{p.rewindDisabledReason}</span> : null}
            </div>
          ) : null
          rows.push({ key: b.key, seq: focusedUser ? p.focusSeq! : b.turnSeq, node: <RewoundRows count={b.messageCount} rows={folded} focus={focus} restoreAction={restoreAction} /> })
        }
        break
      }
      case 'user':
        turnText = []
        rows.push({
          key: b.key,
          node: <UserBubble
            block={b}
            nodeId={p.nodeId}
            readOnly={p.readOnly}
            onResend={p.onResendMessage ? () => p.onResendMessage?.(b) : undefined}
            resent={p.resentMessageIds?.has(b.messageId)}
            rewind={p.onRewind && turnMessages.has(b.messageId) ? { onClick: () => p.onRewind?.(b), disabledReason: p.rewindDisabledReason } : undefined}
          />,
        })
        break
      case 'turn_start':
        turnText = []
        rows.push({ key: b.key, node: <TurnDivider turnId={b.turnId} ts={b.ts} agentStarted={b.agentStarted} /> })
        break
      case 'thinking':
        // 想完了却没有内容的思考块不占一行（ThinkingView 也不画它），否则会多出一段空的行间距
        // 外观设置里隐藏了思考的，也不算一步
        if ((b.done && !b.text.trim()) || opts.thinkingHidden) break
        rows.push({ key: b.key, node: <ThinkingView block={b} />, line: true, step: { kind: 'thinking', failed: false, running: !b.done } })
        break
      case 'assistant':
        if (b.text.trim()) turnText.push(b.text.trim())
        rows.push({ key: b.key, node: <AssistantMessage block={b} readOnly={p.readOnly} /> })
        break
      case 'tool': {
        if (tree.nested.has(b.key)) break
        const approval = approvalOf.get(b.key)
        // 子 agent 算一步，它内部的调用不算（它们收在子 agent 的块里）
        const state = subagentState(b, p.tasksLive ?? true)
        rows.push({
          key: b.key,
          node: <ToolNode block={b} tree={tree} approval={approval ? { block: approval, deviceLabel: p.deviceLabel } : undefined} />,
          line: true,
          step: { kind: b.category, failed: state === 'error', running: state === 'running' || state === 'background' },
        })
        break
      }
      case 'task':
        rows.push({ key: b.key, node: <TaskPanel task={b.task} /> })
        break
      case 'notice':
        // 命令输出是一个块，其余是一行灰字 / 黄字
        rows.push({ key: b.key, node: <NoticeLine block={b} modelLabel={p.modelLabel} />, line: b.code !== 'command_output' })
        break
      case 'agent_input':
        rows.push({ key: b.key, node: <AgentInputLine note={b.note} />, line: true })
        break
      case 'plan':
        rows.push({ key: b.key, node: <PlanCard block={b} /> })
        break
      case 'permission':
        if (merged.has(b.key)) break
        rows.push({
          key: b.key,
          node: (
            <PermissionCard
              block={b}
              deviceLabel={p.deviceLabel}
              onRespond={p.onRespond}
              busy={p.respondingIds.has(b.requestId)}
              settled={p.settledIds?.get(b.requestId)}
              todoOrigin={p.todoOrigin}
              recordAsRule={p.nodeId && p.sessionId ? { nodeId: p.nodeId, sessionId: p.sessionId } : undefined}
              targetMode={b.kind === 'mode_change' && b.detail.mode ? { label: p.modeLabel(b.detail.mode), dangerous: p.isDangerousMode?.(b.detail.mode) ?? false } : undefined}
            />
          ),
          // 带着问题和回答的不是一行字，和消息一样留正常间距
          line: (!!b.resolved && !(b.kind === 'question' && b.resolved.answers)) || !!p.settledIds?.get(b.requestId),
        })
        break
      case 'turn_done': {
        const last = b === lastDone
        const onFork = p.onFork
        const fork = onFork && (last || (p.forkAtTurn && b.turnId !== undefined))
          ? { onClick: () => onFork(last ? undefined : b.turnId), disabledReason: p.forkDisabledReason }
          : undefined
        rows.push({ key: b.key, node: <TurnUsage block={b} copyText={turnText.length > 0 ? turnText.join('\n\n') : undefined} finish={p.liveFinish?.key === b.key ? (p.liveFinish.animate ? 'animate' : 'still') : undefined} fork={fork} /> })
        turnText = []
        break
      }
      case 'error':
        rows.push({ key: b.key, node: <ErrorView block={b} autoUnavailable={b.key === latestErrorKey} onRetry={b.key === retryKey ? p.onRetryTurn : undefined} onAllowAccountSwitch={b.key === retryKey ? p.onAllowAccountSwitch : undefined} /> })
        break
      case 'system': {
        const git = p.git
        const conflict: ConflictActions | undefined =
          git && b.kind === 'git' && b === latestSync && b.action === 'sync_conflicts' && git.merging !== false
            ? { busy: git.busy, onResolve: git.onResolve, onAbort: git.onAbort }
            : undefined
        rows.push({ key: b.key, node: <SystemLine block={b} modelLabel={p.modelLabel} modeLabel={p.modeLabel} conflict={conflict} />, line: !conflict })
        break
      }
    }
    for (let i = start; i < rows.length; i++) rows[i]!.seq ??= b.seq
  }
  rows = groupSteps(rows, !!p.running, opts, p.focusSeq)
  if (p.activity) rows.push({ key: 'activity', node: <ActivityLine activity={p.activity} />, line: true })
  for (const m of p.pending) {
    rows.push({
      key: `pending-${m.messageId}`,
      node: <PendingBubble msg={m} nodeId={p.nodeId} onRetry={() => p.onRetryPending(m.messageId)} onEdit={() => p.onEditPending(m.messageId)} onDelete={() => p.onDeletePending(m.messageId)} />,
    })
  }
  return rows
}

/** 消息流：自动跟随底部、向上翻页拉历史、「↓ 新消息」浮标；超长会话虚拟化。 */
export function MessageList(props: MessageListProps) {
  return (
    <TaskLiveContext.Provider value={props.tasksLive ?? true}>
      <MessageListView {...props} />
    </TaskLiveContext.Provider>
  )
}

function MessageListView(props: MessageListProps) {
  const { t } = useTranslation()
  const thinkingHidden = usePrefs((s) => s.thinkingDisplay === 'hidden')
  const allSteps = usePrefs((s) => s.toolSteps === 'all')
  const rows = buildRows(props, t, { thinkingHidden, allSteps })
  // 收起的步骤哪几段展开了（按这一段第一行的 key）：放在这里，行被虚拟化卸掉再装回来也不丢
  const [openSteps, setOpenSteps] = useState<ReadonlySet<string>>(() => new Set())
  const stepGroups = useMemo<StepGroupsState>(
    () => ({
      open: openSteps,
      setOpen: (id, open) =>
        setOpenSteps((cur) => {
          if (cur.has(id) === open) return cur
          const next = new Set(cur)
          if (open) next.add(id)
          else next.delete(id)
          return next
        }),
    }),
    [openSteps],
  )
  const scrollRef = useRef<HTMLDivElement>(null)
  const [following, setFollowing] = useState(true)
  const [unseen, setUnseen] = useState(false)
  const followingRef = useRef(true)
  const lastCount = useRef(0)
  const virtual = rows.length > VIRTUALIZE_THRESHOLD
  /**
   * 正在往前加载的这一批。`from`、`keys`：发起时已加载的最早事件、已有的行；`height`：并入之前内容的高度。
   * `reveal`：点按钮发起的，并入后露出新内容；滚动发起的保持视口位置。
   */
  const older = useRef<{ session?: string; from?: number; keys: Set<string>; height: number; reveal: boolean } | null>(null)
  const rowsRef = useRef(rows)
  rowsRef.current = rows
  /** 刚被定位到的那一行（key），高亮一会儿。 */
  const [flash, setFlash] = useState<string | null>(null)
  /** 虚拟化时行所在的容器：排在顶部留白和「加载更早」按钮后面，它在滚动内容里的偏移就是 virtualizer 的 `scrollMargin`。 */
  const listRef = useRef<HTMLDivElement>(null)
  const [scrollMargin, setScrollMargin] = useState(0)
  const measureMargin = useCallback(() => {
    const list = listRef.current
    if (list) setScrollMargin(list.offsetTop)
  }, [])

  const virtualizer = useVirtualizer({
    count: virtual ? rows.length : 0,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 96,
    overscan: 10,
    getItemKey: (i) => rows[i]?.key ?? i,
    scrollMargin,
    scrollPaddingEnd: REVEAL_OVERLAP_PX,
  })
  // 按钮出现 / 消失、换字号都会让行容器挪位置
  useLayoutEffect(measureMargin, [measureMargin, virtual, props.hasMoreOlder, props.loadingOlder])

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    if (virtual) virtualizer.scrollToIndex(rows.length - 1, { align: 'end' })
    el.scrollTop = el.scrollHeight
  }, [virtual, virtualizer, rows.length])

  const loadOlder = (reveal: boolean): void => {
    older.current = { session: props.sessionId, from: props.oldestSeq, keys: new Set(rows.map((r) => r.key)), height: scrollRef.current?.scrollHeight ?? 0, reveal }
    // 按收起步骤之后的行数算够不够，只看新拉到的这一批
    props.onLoadOlder((events) => buildRows({ ...props, blocks: buildView(events).blocks, pending: [], activity: null, running: false }, t, { thinkingHidden, allSteps }).length >= OLDER_ROWS)
  }

  const onScroll = (): void => {
    const el = scrollRef.current
    if (!el) return
    // 点了按钮又自己往下滚开了：加载完不再跳过去
    if (older.current && el.scrollTop >= LOAD_OLDER_PX) older.current.reveal = false
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < FOLLOW_THRESHOLD_PX
    followingRef.current = atBottom
    setFollowing(atBottom)
    if (atBottom) setUnseen(false)
    if (el.scrollTop < LOAD_OLDER_PX && props.hasMoreOlder && !props.loadingOlder) loadOlder(false)
  }

  // 新内容到达：跟随则贴底，否则亮「新消息」浮标；更早的一批并入后露出它（点按钮）或保持视口位置（滚动）。
  useLayoutEffect(() => {
    const el = scrollRef.current
    if (!el) return
    const load = older.current
    const low = props.oldestSeq
    if (load && load.session === props.sessionId && load.from !== undefined && low !== undefined && low < load.from) {
      older.current = null
      const { from, keys } = load
      const rs = rowsRef.current
      // 原来最上面的那一行现在排在哪（它可能和新拉到的内容合成了一行）
      const first = Math.max(0, focusRowIndex(rs, from))
      if (load.reveal) {
        // 虚拟化时没量过的行只有估计高度，按行号定位，量完由 virtualizer 校正（露出的那一截是 `scrollPaddingEnd`）
        if (virtual && first > 0) virtualizer.scrollToIndex(first - 1, { align: 'end' })
        else el.scrollTop = virtual ? 0 : Math.max(0, el.scrollHeight - load.height - el.clientHeight + REVEAL_OVERLAP_PX)
        followingRef.current = el.scrollHeight <= el.clientHeight
        setFollowing(followingRef.current)
        // 同一段折叠步骤向前延伸时，摘要的 key 会变，末尾却还是原来那一步。
        const added = rs.some((row) => (row.lastStepSeq ?? row.seq ?? from) < from && !keys.has(row.key))
        if (!added && props.hasMoreOlder && low > 1) toast.info(t('session.olderMerged'))
      } else if (followingRef.current) {
        scrollToBottom()
      } else if (virtual) {
        // 同样按行号：估计的高度前后相减会差出几百像素
        virtualizer.scrollToIndex(first, { align: 'start' })
      } else {
        el.scrollTop += el.scrollHeight - load.height
      }
    } else if (followingRef.current) {
      scrollToBottom()
    } else if (rows.length > lastCount.current) {
      setUnseen(true)
    }
    // 加载期间末尾还在长：高度记到最新，并入时的差才只是上面多出来的
    if (older.current) older.current.height = el.scrollHeight
    lastCount.current = rows.length
  }, [props.blocks, props.pending, props.hasMoreOlder, props.oldestSeq, props.sessionId, rows.length, virtual, virtualizer, scrollToBottom, t])

  // 内容高度变化（图片 / 代码高亮 / 流式增长）时，跟随状态下继续贴底
  useEffect(() => {
    const el = scrollRef.current?.firstElementChild
    if (!el || typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(() => {
      measureMargin()
      if (followingRef.current) scrollToBottom()
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [scrollToBottom, measureMargin])

  // 搜索命中的定位：不再跟随底部，把那一行滚到中间并高亮。虚拟化时目标行可能还没渲染，交给 virtualizer 按下标滚
  const { focusSeq, onFocused } = props
  useEffect(() => {
    if (focusSeq == null) return
    const rs = rowsRef.current
    const idx = focusRowIndex(rs, focusSeq)
    onFocused?.()
    if (idx < 0) return
    followingRef.current = false
    setFollowing(false)
    if (virtual) virtualizer.scrollToIndex(idx, { align: 'center' })
    else scrollRef.current?.querySelector(`[data-index="${idx}"]`)?.scrollIntoView({ block: 'center' })
    setFlash(rs[idx]!.key)
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 只在要定位的 seq 变化时跑一次
  }, [focusSeq])
  useEffect(() => {
    if (flash === null) return
    const timer = setTimeout(() => setFlash(null), FLASH_MS)
    return () => clearTimeout(timer)
  }, [flash])

  useEffect(() => {
    if (!props.scrollToRequest) return
    const el = scrollRef.current?.querySelector(`[data-request="${CSS.escape(props.scrollToRequest)}"]`)
    el?.scrollIntoView({ block: 'center', behavior: scrollBehavior() })
  }, [props.scrollToRequest])

  return (
    <StepGroupsContext.Provider value={stepGroups}>
      <div className="relative min-h-0 flex-1">
        <div ref={scrollRef} onScroll={onScroll} className="scroll-thin h-full overflow-y-auto" data-testid="message-list">
          {/* 虚拟化时 relative：行容器的 offsetTop 相对这里量，也就是它在滚动内容里的偏移 */}
          <div className={cn('chat-column py-4', props.bottomInset && 'pb-[calc(6.5rem+env(safe-area-inset-bottom))]', virtual && 'relative')}>
            {props.hasMoreOlder ? (
              <div className="flex justify-center pb-3">
                <Button variant="outline" size="sm" className="rounded-full bg-surface" onClick={() => loadOlder(true)} disabled={props.loadingOlder} data-testid="load-older">
                  {props.loadingOlder ? <Loader2 className="size-3.5 animate-spin" /> : null}
                  {t('session.loadOlder')}
                </Button>
              </div>
            ) : null}
            {virtual ? (
              // 行绝对定位在自己的容器里，容器排在顶部留白和「加载更早」后面，第一行不会压在按钮上；`v.start` 含 scrollMargin，要减回去
              <div ref={listRef} className="relative" style={{ height: virtualizer.getTotalSize() }} data-testid="message-rows">
                {virtualizer.getVirtualItems().map((v) => {
                  const row = rows[v.index]
                  if (!row) return null
                  return (
                    <div key={row.key} data-index={v.index} ref={virtualizer.measureElement} className={cn('absolute inset-x-0 top-0', rowGap(rows, v.index), flash === row.key && 'search-flash')} style={{ transform: `translateY(${v.start - scrollMargin}px)` }}>
                      {row.node}
                    </div>
                  )
                })}
              </div>
            ) : (
              rows.map((row, i) => (
                <div key={row.key} data-index={i} className={cn(rowGap(rows, i), flash === row.key && 'search-flash')}>
                  {row.node}
                </div>
              ))
            )}
          </div>
        </div>
        {props.finding ? (
          <div className="absolute inset-0 z-10 flex items-center justify-center bg-bg/60" role="status" aria-busy="true" data-testid="message-list-finding">
            <span className="inline-flex items-center gap-2 rounded-md bg-surface px-3 py-2 text-sm text-fg-muted shadow-pop">
              <Loader2 className="size-4 animate-spin" aria-hidden />
              {t('session.findingMessage')}
            </span>
          </div>
        ) : null}
        {!following && unseen ? (
          // 只有一个圆形向下箭头，文字放进 aria-label / title
          <Button variant="outline" size="icon" className={cn('absolute left-1/2 -translate-x-1/2 rounded-full bg-surface shadow-pop', props.bottomInset ? 'bottom-[calc(6rem+env(safe-area-inset-bottom))]' : 'bottom-3')} aria-label={t('session.newMessages')} title={t('session.newMessages')} onClick={() => { followingRef.current = true; setFollowing(true); setUnseen(false); scrollToBottom() }} data-testid="new-messages">
            <ArrowDown className="size-4" />
          </Button>
        ) : null}
      </div>
    </StepGroupsContext.Provider>
  )
}
