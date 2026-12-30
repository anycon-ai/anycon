import { FlowInboxDetail } from './FlowInboxDetail'
// 「待处理」页里一个条目的两种样子：列表里的一行（`InboxRow`）和展开后的详情（`InboxDetail`）。
// 权限请求、计划、提问在详情里用的是会话页同一个 `PermissionCard`，按钮只在详情里：行上没有任何不看内容就能答复的入口。
import { TwinQuestionForm } from '@/features/twin/Question'
import { useMemo, useState, type ReactNode } from 'react'
import { Link } from '@tanstack/react-router'
import { AlertTriangle, ChevronRight, ClipboardCheck, ClipboardList, ExternalLink, HelpCircle, Hourglass, ListPlus, ScrollText, ShieldQuestion, Smartphone } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cleanHintText, displayHint } from '@/lib/hint'
import { shortNodeId } from '@/lib/ids'
import { useDeviceLabel, useRespondPermission } from '@/features/session/hooks'
import { PermissionCard } from '@/features/session/ui/PermissionCard'
import { TodoOriginLink } from '@/features/todos/ui/TodoOrigin'
import { isAgentSource } from '@/features/todos/source'
import { useNodes } from '@/stores/nodes'
import { useSessions, type SessionItem } from '@/stores/sessions'
import type { EnrollItem } from '@/stores/enroll'
import type { ViewTodo } from '@/features/todos/types'
import { Markdown } from '@/components/Markdown'
import { useSwitchToNode } from '@/lib/useSwitchToNode'
import { unreachableReason } from '@/lib/unreachable'
import type { NodeConnState } from '@/transport/connection'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Chip } from '@/ui/Misc'
import { holdHandled, unmarkHandled } from '@/features/session/inflight'
import { RuleMeta, RuleText } from '@/features/rules/ui/RuleParts'
import { ruleKey, useRuleOps } from '@/features/rules/ui/useRuleOps'
import type { InboxItem, InboxItemKind, RequestItem, RuleInboxItem } from '../derive'
import { useInboxActive } from '../active'
import { permissionBlock } from '../block'
import { useItemInfo } from './info'
import { ReviewBriefLine, ReviewDetail, ReviewRowActions, ReviewSince } from './ReviewParts'

/** 行和详情里的操作（处理后的焦点转移由页面负责）。 */
export interface InboxActions {
  archive: (s: SessionItem) => void
  /** 打开接入请求的批准对话框（spec/web.md § 4.3.2）。 */
  reviewEnroll: (e: EnrollItem) => void
  /** 「稍后」：收下（`reviewed`）/ 丢掉（`dropped`，不是删除）。 */
  acceptLater: (t: ViewTodo) => void
  dismissLater: (t: ViewTodo) => void
}

const KIND_ICON: Record<InboxItemKind, typeof AlertTriangle> = {
  flow_gate: ClipboardCheck,
  flow_pause: Hourglass,
  twin_question: HelpCircle,
  permission: ShieldQuestion,
  plan: ClipboardList,
  question: HelpCircle,
  enroll: Smartphone,
  error: AlertTriangle,
  waiting: Hourglass,
  review: ClipboardCheck,
  later: ListPlus,
  rule: ScrollText,
}

/** 不靠颜色分辨：每种都有文字标签。 */
const KIND_TONE: Record<InboxItemKind, 'warning' | 'info' | 'danger' | 'success'> = {
  flow_gate: 'warning',
  flow_pause: 'warning',
  twin_question: 'warning',
  permission: 'warning',
  plan: 'warning',
  question: 'warning',
  enroll: 'info',
  error: 'danger',
  waiting: 'warning',
  review: 'success',
  later: 'info',
  rule: 'info',
}

/** 只有 hub 说节点离线时才说它离线；连不上 hub、还没同步完时只说这是上次报告的。 */
export function CachedChip({ nodeName, conn }: { nodeName: string; conn?: NodeConnState }) {
  const { t } = useTranslation()
  return (
    <Chip tone="warning" title={t(unreachableReason(conn) === 'node' ? 'inbox.cachedHint' : 'inbox.cachedHintPlain', { node: nodeName })} testId="inbox-cached">
      {t('inbox.cached')}
    </Chip>
  )
}

/** 行：主按钮（选中 / 展开）+ 不需要看详情的操作（归档、查看接入请求）。`children` 是手机上展开后的详情。 */
export function InboxRow({
  item,
  mode,
  selected,
  showNode,
  actions,
  onSelect,
  children,
}: {
  item: InboxItem
  mode: 'split' | 'overlay' | 'inline'
  selected: boolean
  /** 勾了多个节点时，行上标出节点。 */
  showNode: boolean
  actions: InboxActions
  onSelect: (key: string) => void
  children?: ReactNode
}) {
  const { t } = useTranslation()
  const info = useItemInfo(item)
  const Icon = KIND_ICON[item.kind]
  const lead = [info.sessionTitle, info.project, showNode ? info.nodeName : undefined].filter(Boolean).join(' · ')
  const since = item.kind === 'review' ? <ReviewSince item={item} /> : info.since
  const expanded = mode === 'inline' && selected
  return (
    <li
      data-inbox-row={item.key}
      data-kind={item.kind}
      data-selected={selected ? 'true' : undefined}
      data-testid="inbox-row"
      className={cn('rounded-lg border bg-surface', selected && mode === 'split' ? 'border-accent/50 bg-accent-subtle' : 'border-border')}
    >
      <button
        type="button"
        data-inbox-focus
        data-testid="inbox-row-main"
        // 手机：展开 / 收起；桌面：当前显示在右边的那一条
        aria-expanded={mode === 'inline' ? expanded : undefined}
        aria-current={mode === 'split' && selected ? 'true' : undefined}
        onClick={() => onSelect(item.key)}
        className="flex min-h-11 w-full min-w-0 items-start gap-3 rounded-lg px-3 py-2.5 text-left hover:bg-bg-hover"
      >
        <Icon className="mt-0.5 size-icon shrink-0 text-fg-muted" aria-hidden />
        <span className="min-w-0 flex-1">
          <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="min-w-0 flex-1 truncate font-medium [overflow-wrap:anywhere]">{info.title}</span>
            <Chip tone={KIND_TONE[item.kind]}>{t(item.kind === 'twin_question' ? 'inbox.kind.question' : item.kind === 'later' && !isAgentSource(item.todo.source) ? 'inbox.kind.laterOther' : `inbox.kind.${item.kind}`)}</Chip>
            {info.online && item.kind !== 'waiting' ? null : <CachedChip nodeName={info.nodeName} conn={info.conn} />}
          </span>
          <span className="mt-0.5 block truncate text-xs text-fg-subtle">
            {lead ? `${lead} · ` : null}
            {since}
          </span>
          {item.kind === 'review' ? <ReviewBriefLine todo={item.todo} /> : null}
        </span>
        {mode === 'inline' ? <ChevronRight className={cn('mt-1 size-icon shrink-0 text-fg-subtle transition-transform', expanded && 'rotate-90')} aria-hidden /> : null}
      </button>
      <RowActions item={item} actions={actions} online={info.online} sessionId={info.sessionId} nodeParam={info.nodeParam} selected={selected} onSelect={onSelect} />
      {children}
    </li>
  )
}

/** 会话类和接入类条目的行内操作；权限请求、计划、提问没有（要先展开看详情）。 */
function RowActions({ item, actions, online, sessionId, nodeParam, selected, onSelect }: { item: InboxItem; actions: InboxActions; online: boolean; sessionId?: string; nodeParam: string; selected: boolean; onSelect: (key: string) => void }) {
  const { t } = useTranslation()
  const small = 'max-md:min-h-11 max-md:px-4'
  switch (item.kind) {
    case 'permission':
    case 'plan':
    case 'question':
    case 'rule':
    case 'twin_question':
    case 'flow_gate':
    case 'flow_pause':
      // 请求、计划、提问和待确认的规则：行上没有任何动作，答复 / 确认只在显示着全文的详情里
      return null
    case 'enroll':
      return (
        <div className="flex gap-2 px-3 pb-2.5 pl-10">
          <Button size="sm" variant="primary" className={small} onClick={() => actions.reviewEnroll(item.enroll)} data-testid="inbox-review">
            {t('inbox.review')}
          </Button>
        </div>
      )
    case 'review':
      return <ReviewRowActions item={item} online={online} selected={selected} onSelect={onSelect} small={small} />
    case 'later':
      return (
        <div className="flex flex-wrap gap-2 px-3 pb-2.5 pl-10">
          <Button size="sm" variant="primary" className={small} disabled={!online} onClick={() => actions.acceptLater(item.todo)} data-testid="inbox-accept">
            {t('inbox.accept')}
          </Button>
          <Button size="sm" variant="secondary" className={small} disabled={!online} onClick={() => actions.dismissLater(item.todo)} data-testid="inbox-dismiss">
            {t('inbox.dismiss')}
          </Button>
        </div>
      )
    case 'waiting':
    case 'error':
      return (
        <div className="flex flex-wrap gap-2 px-3 pb-2.5 pl-10">
          {sessionId ? (
            <Link to="/n/$node/s/$session" params={{ node: nodeParam, session: sessionId }} className={cn('inline-flex h-control-sm select-none items-center rounded-md border border-border-strong px-3 text-control-sm font-medium text-fg hover:bg-bg-hover', small)} data-testid="inbox-open">
              {t('inbox.open')}
            </Link>
          ) : null}
          {item.kind === 'waiting' ? null : (
            <Button size="sm" variant="secondary" className={small} disabled={!online} onClick={() => actions.archive(item.session)} data-testid="inbox-archive">
              {t('inbox.archive')}
            </Button>
          )}
        </div>
      )
  }
}

/** 详情。`data-inbox-detail`：Enter 把焦点移进来时找它。 */
export function InboxDetail({ item, armed, outside }: { item: InboxItem; /** 答复按钮已经解锁（刚换到这条请求的头一小会儿是锁着的，`ARM_DELAY_MS`）。 */ armed: boolean; /** 这条在左栏节点过滤器之外（从通知点进来的）：显示说明和「显示这个节点」。 */ outside?: { onShow: () => void } }) {
  switch (item.kind) {
    case 'permission':
    case 'plan':
    case 'question':
      return <RequestDetail item={item} armed={armed} outside={outside} />
    case 'twin_question': return <div data-inbox-detail data-testid="inbox-detail" data-kind="twin_question" className="space-y-3"><OutsideNote outside={outside} item={item} /><DetailHeader item={item} /><TwinQuestionForm key={item.key} nodeId={item.nodeId} question={item.question} armed={armed} /><Link to="/todos/$node/$todo" params={{ node: item.nodeId, todo: item.question.todo_id }} className="text-accent-text">{item.question.todo_id}</Link></div>
    case 'rule':
      return <RuleDetail key={item.key} item={item} armed={armed} outside={outside} />
    default:
      return <PlainDetail item={item} outside={outside} armed={armed} />
  }
}

function DetailHeader({ item }: { item: InboxItem }) {
  const { t } = useTranslation()
  const info = useItemInfo(item)
  return (
    <div className="space-y-1.5">
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-xs text-fg-subtle" data-testid="inbox-detail-meta">
        <dt>{t('inbox.node')}</dt>
        <dd className="min-w-0 truncate text-fg-muted" data-testid="inbox-detail-node">
          {info.nodeName}
        </dd>
        {info.sessionId ? (
          <>
            <dt>{t('inbox.session')}</dt>
            <dd className="min-w-0 truncate text-fg-muted [overflow-wrap:anywhere]" data-testid="inbox-detail-session">
              {info.sessionTitle ?? info.title}
            </dd>
          </>
        ) : null}
        {info.project ? (
          <>
            <dt>{t('inbox.project')}</dt>
            <dd className="min-w-0 truncate text-fg-muted">{info.project}</dd>
          </>
        ) : null}
      </dl>
      <p className="text-xs text-fg-subtle" data-testid="inbox-detail-since">{item.kind === 'review' ? <ReviewSince item={item} /> : info.since}</p>
      {info.online ? null : (
        <p className="flex items-start gap-1.5 rounded-md border border-warning/40 bg-warning-subtle px-2.5 py-1.5 text-sm text-warning" role="status" data-testid="inbox-cached-note">
          <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
          {t(unreachableReason(info.conn) === 'node' ? 'inbox.cachedBody' : 'inbox.cachedBodyNotConnected', { node: info.nodeName })}
        </p>
      )}
      {info.sessionId ? (
        <Link to="/n/$node/s/$session" params={{ node: info.nodeParam, session: info.sessionId }} className="inline-flex min-h-8 items-center gap-1 text-sm font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="inbox-open-session">
          {t('inbox.openSession')}
          <ExternalLink className="size-3.5" aria-hidden />
        </Link>
      ) : null}
    </div>
  )
}

function RequestDetail({ item, armed, outside }: { item: RequestItem; armed: boolean; outside?: { onShow: () => void } }) {
  const { t } = useTranslation()
  // 只有「待处理」是眼前的页面时发起的答复才算「在这里处理的」
  const { respond, responding, settled } = useRespondPermission(item.nodeId, { handledHere: useInboxActive() })
  const deviceLabel = useDeviceLabel(item.nodeId)
  const info = useItemInfo(item)
  const sessionAgent = useSessions((s) => s.list[item.sessionId]?.agent)
  const todoId = useSessions((s) => s.list[item.sessionId]?.todo_id)
  const agent = useNodes((s) => s.byId[item.nodeId]?.agents.find((a) => a.id === sessionAgent))
  const block = useMemo(() => permissionBlock(item.request), [item.request])
  const mode = block.kind === 'mode_change' && block.detail.mode ? agent?.modes?.find((m) => m.id === block.detail.mode) : undefined
  const targetMode = block.kind === 'mode_change' && block.detail.mode ? { label: mode?.label ?? block.detail.mode, dangerous: mode?.risk === 'dangerous' } : undefined
  return (
    <div className="space-y-3" data-inbox-detail data-testid="inbox-detail" data-kind={item.kind}>
      <OutsideNote outside={outside} item={item} />
      <DetailHeader item={item} />
      {/* 和会话页同一个卡片：命令、工作目录、全部选项。节点连不上时按钮禁用（答复发不出去） */}
      <PermissionCard block={block} deviceLabel={deviceLabel} onRespond={respond} busy={!armed || responding.has(item.request.request_id) || !info.online} settled={settled.get(item.request.request_id)} targetMode={targetMode} recordAsRule={{ nodeId: item.nodeId, sessionId: item.sessionId }} todoOrigin={todoId ? <TodoOriginLink nodeId={item.nodeId} todoId={todoId} label={t('permission.fromTodo')} testId="permission-todo" className="inline-flex min-w-0 items-center gap-1 text-accent-text hover:underline" /> : undefined} />
    </div>
  )
}

function PlainDetail({ item, outside, armed }: { item: Exclude<InboxItem, RequestItem | RuleInboxItem>; armed: boolean; outside?: { onShow: () => void } }) {
  const { t } = useTranslation()
  const info = useItemInfo(item)
  return (
    <div className="space-y-3" data-inbox-detail data-testid="inbox-detail" data-kind={item.kind}>
      <OutsideNote outside={outside} item={item} />
      <h3 className="text-base font-semibold [overflow-wrap:anywhere]">{info.title}</h3>
      <DetailHeader item={item} />
      {(item.kind === 'flow_gate' || item.kind === 'flow_pause') ? <FlowInboxDetail key={item.key} item={item} nodeParam={info.nodeParam} online={info.online} armed={armed} /> : null}
      {item.kind === 'error' ? <p className="text-sm text-fg-muted">{t('inbox.errorBody')}</p> : null}
      {item.kind === 'waiting' ? <p className="text-sm text-fg-muted">{t('inbox.waitingBody')}</p> : null}
      {item.kind === 'enroll' ? <EnrollSummary item={item.enroll} nodeName={info.nodeName} /> : null}
      {item.kind === 'review' ? <ReviewDetail item={item} online={info.online} /> : null}
      {item.kind === 'later' ? (
        <div className="space-y-2 text-sm">
          <p className="text-fg-muted">{t(isAgentSource(item.todo.source) ? 'inbox.laterBody' : 'inbox.laterBodyOther')}</p>
          {item.todo.body ? (
            <div className="rounded-md border border-border p-3" data-testid="inbox-later-body">
              <Markdown text={item.todo.body} />
            </div>
          ) : null}
          <LaterSource todo={item.todo} />
        </div>
      ) : null}
    </div>
  )
}

/**
 * 待确认的规则的详情：全文（纯文字）、范围、来源、状态都在眼前，确认的按钮在它们下面。和请求一样，刚换到这一条的头一小会儿按钮是锁着的
 * （`armed`），不会在没看清的时候被点到；动作只对在线的节点可用。确认 = 它会原样进之后每个会话的系统提示。
 */
function RuleDetail({ item, armed, outside }: { item: RuleInboxItem; armed: boolean; outside?: { onShow: () => void } }) {
  const { t } = useTranslation()
  const info = useItemInfo(item)
  const { ops, dialogs } = useRuleOps({ hold: () => holdHandled(item.key), release: () => unmarkHandled(item.key) })
  const off = !armed || !info.online || ops.busy.has(ruleKey(item.rule))
  // 打开这一条时看到的版本：之后变了（别处改了）就说明，动作重新锁一会儿，确认的是新的这一版
  const [firstSeen] = useState(item.rule.updated_ms)
  const changed = item.rule.updated_ms !== firstSeen
  return (
    <div className="space-y-3" data-inbox-detail data-testid="inbox-detail" data-kind="rule">
      <OutsideNote outside={outside} item={item} />
      <h3 className="text-base font-semibold">{t('inbox.ruleTitle')}</h3>
      {changed ? (
        <p className="rounded-md border border-warning/40 bg-warning-subtle px-2.5 py-1.5 text-sm text-warning" role="status" data-testid="inbox-rule-changed">
          {t('rules.errors.changedReadAgain')}
        </p>
      ) : null}
      <div className="rounded-md border border-border bg-bg-subtle p-3">
        <RuleText text={item.rule.text} testId="inbox-rule-text" />
      </div>
      <RuleMeta rule={item.rule} showNode={false} />
      <p className="text-sm text-fg-muted">{t('inbox.ruleBody')}</p>
      <p className="text-xs text-fg-subtle">{info.since}</p>
      {info.online ? null : (
        <p className="flex items-start gap-1.5 rounded-md border border-warning/40 bg-warning-subtle px-2.5 py-1.5 text-sm text-warning" role="status" data-testid="inbox-cached-note">
          <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
          {t(unreachableReason(info.conn) === 'node' ? 'inbox.cachedBody' : 'inbox.cachedBodyNotConnected', { node: info.nodeName })}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="primary" className="max-md:min-h-11" disabled={off} onClick={() => void ops.setStatus(item.rule, 'active')} data-testid="inbox-rule-confirm">
          {t('rules.actions.confirm')}
        </Button>
        <Button size="sm" variant="secondary" className="max-md:min-h-11" disabled={off} onClick={() => ops.edit(item.rule, true)} data-testid="inbox-rule-edit">
          {t('rules.actions.editConfirm')}
        </Button>
        <Button size="sm" variant="secondary" className="max-md:min-h-11" disabled={off} onClick={() => void ops.setStatus(item.rule, 'rejected')} data-testid="inbox-rule-reject">
          {t('rules.actions.reject')}
        </Button>
      </div>
      {dialogs}
    </div>
  )
}

/** 「稍后」详情里的来源：会话还在就是回到它的链接，不在了就说明（不留一句没法点的话）。 */
function LaterSource({ todo }: { todo: ViewTodo }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const sessionId = todo.source.session_id
  const known = useSessions((s) => (sessionId ? !!s.list[sessionId] : false))
  if (!sessionId) return null
  return (
    <p className="text-xs text-fg-muted" data-testid="inbox-later-source">
      {known ? (
        <Link to="/n/$node/s/$session" params={{ node: shortNodeId(todo.node_id, order), session: sessionId }} className="inline-flex min-h-8 items-center font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="inbox-later-open-session">
          {t('todos.fromSession')}
        </Link>
      ) : (
        t('todos.sessionGone')
      )}
    </p>
  )
}

function EnrollSummary({ item, nodeName }: { item: EnrollItem; nodeName: string }) {
  const { t } = useTranslation()
  const hint = displayHint(item.info.hint)
  return (
    <div className="space-y-1 text-sm text-fg-muted">
      <p>{t('inbox.enrollBody', { node: nodeName })}</p>
      <p className="text-xs text-fg-subtle">{[hint.name ?? t('inbox.enrollUnknown'), hint.platform].filter(Boolean).join(' · ')}</p>
    </div>
  )
}

/** 从通知点进来、但不在左栏节点过滤器勾选里的条目：照常显示，写明它属于哪里，给一个把这个节点勾上的按钮（不自动切换）。 */
function OutsideNote({ outside, item }: { outside?: { onShow: () => void }; item: InboxItem }) {
  const { t } = useTranslation()
  const info = useItemInfo(item)
  const sw = useSwitchToNode(item.nodeId)
  if (!outside) return null
  // 节点有分组：说它属于哪个空间、「切换到这个空间」；没有分组：原来的「显示这个节点」
  return (
    <div className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-bg-subtle px-2.5 py-1.5 text-sm" data-testid="inbox-outside-note">
      <span className="min-w-0 flex-1">{sw.spaceLabel ? t('spaces.outsideSpace', { space: sw.spaceLabel }) : t('inbox.outsideFilter', { node: info.nodeName })}</span>
      <Button size="sm" variant="outline" className="max-md:min-h-11" onClick={sw.spaceLabel ? sw.switchTo : outside.onShow} data-testid={sw.spaceLabel ? 'inbox-switch-space' : 'inbox-show-node'}>
        {sw.spaceLabel ? t('spaces.switchToSpace') : t('inbox.showNode')}
      </Button>
    </div>
  )
}

/** 选中的条目不在列表里了：被处理掉了，或者它的节点离开了当前选择（别的设备改了分组）。不替用户挑下一条，留一个占位（`data-inbox-detail`，Enter 能把焦点移进来）。 */
export function GhostDetail({ item, hasNext, onNext, replacedBy, leftSelection, onShow }: { item: InboxItem | null; hasNext: boolean; onNext: () => void; /** 占位是被同一个会话的真正请求取代的。 */ replacedBy: boolean; /** 它离开是因为它的节点离开了当前选择，不是因为被处理了。 */ leftSelection: boolean; onShow: () => void }) {
  const { t } = useTranslation()
  const sessionId = item && 'sessionId' in item ? item.sessionId : undefined
  const order = useNodes((s) => s.order)
  // 节点还在（仍然配对着）、只是现在不在当前选择里：请求可能还在那边等着。说它离开了选择、节点叫什么、现在在哪个空间（没有空间就说没有），给切换过去的按钮
  const entry = useNodes((s) => (item ? s.byId[item.nodeId] : undefined))
  const sw = useSwitchToNode(item?.nodeId ?? '')
  const moved = leftSelection && item !== null && entry !== undefined
  const nodeName = cleanHintText(entry?.name) || (item?.nodeId.slice(0, 8) ?? '')
  return (
    <div className="space-y-2 rounded-lg border border-border bg-bg-subtle p-3" role="status" data-inbox-detail data-testid="inbox-ghost">
      <p className="text-sm font-medium">{moved ? t('inbox.leftSelection') : replacedBy ? t('inbox.detailsArrived') : t('inbox.noLongerWaiting')}</p>
      {moved ? (
        <p className="text-sm text-fg-muted" data-testid="inbox-ghost-moved">
          {sw.spaceLabel ? t('spaces.movedTo', { node: nodeName, space: sw.spaceLabel }) : t('spaces.movedToNone', { node: nodeName })}
        </p>
      ) : (
        <p className="text-sm text-fg-muted">{replacedBy ? t('inbox.detailsArrivedBody') : t('inbox.noLongerWaitingBody')}</p>
      )}
      <div className="flex flex-wrap gap-2">
        {moved ? (
          <Button size="sm" variant="outline" className="max-md:min-h-11" onClick={sw.switchTo} data-testid={sw.spaceLabel ? 'inbox-ghost-switch-space' : 'inbox-ghost-show-node'}>
            {sw.spaceLabel ? t('spaces.switchToSpace') : t('inbox.showNode')}
          </Button>
        ) : null}
        {replacedBy ? (
          <Button size="sm" variant="primary" className="max-md:min-h-11" onClick={onShow} data-testid="inbox-ghost-show">
            {t('inbox.showRequest')}
          </Button>
        ) : null}
        {hasNext ? (
          <Button size="sm" variant={replacedBy ? 'outline' : 'primary'} className="max-md:min-h-11" onClick={onNext} data-testid="inbox-ghost-next">
            {t('inbox.next')}
          </Button>
        ) : null}
        {item && sessionId ? (
          <Link to="/n/$node/s/$session" params={{ node: shortNodeId(item.nodeId, order), session: sessionId }} className="inline-flex min-h-8 items-center text-sm font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="inbox-ghost-open">
            {t('inbox.openSession')}
          </Link>
        ) : null}
      </div>
    </div>
  )
}
