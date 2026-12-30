import { RowLineParts } from '@/ui/RowLineParts'
import { useResumeNotice } from '@/features/flows/resume'
import { syncTwin } from '@/features/twin/service'
import { Button } from '@/ui/Button'
import { supportsTwin, twinQuestions, useTwin } from '@/features/twin/store'
import { useEffect, useMemo, useRef, useState, type Ref } from 'react'
import { Link } from '@tanstack/react-router'
import { ChevronRight, ListChecks, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Logo } from '@/components/Logo'
import { PageHeader } from '@/components/PageHeader'
import { SessionDot } from '@/components/StatusDot'
import { InboxActiveContext } from '@/features/inbox/active'
import { IntegrationInboxList, useIntegrationInbox } from '@/features/integrations/Inbox'
import { useArmed } from '@/features/inbox/arming'
import { displayStatus } from '@/features/session/group'
import { SECTIONS, allItems, deriveInbox, isArmed, nowItems, type InboxItem, type InboxSectionId, type RequestItem } from '@/features/inbox/derive'
import { GhostDetail, InboxDetail, InboxRow } from '@/features/inbox/ui/InboxItems'
import { useMinute } from '@/features/inbox/ui/info'
import { useInboxActions } from '@/features/inbox/ui/useInboxActions'
import { OVERLAY_CLASS, useInboxSelection, type InboxMode } from '@/features/inbox/useSelection'
import { useInbox } from '@/features/inbox/useInbox'
import { useNodesSettled } from '@/features/inbox/useSettled'
import { useInboxKeys } from '@/features/inbox/useInboxKeys'
import { answeredToday, sessionsActiveToday } from '@/features/inbox/today'
import type { ViewTodo } from '@/features/todos/types'
import { cleanOneLine } from '@/features/todos/validate'
import { formatRelative } from '@/lib/format'
import { resolveNodeParam, shortNodeId } from '@/lib/ids'
import { useFilterMarks, useNodeFilter } from '@/lib/nodeFilter'
import { useMediaQuery } from '@/lib/useMediaQuery'
import { useNodes } from '@/stores/nodes'
import { useSessions, type SessionItem } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { Chip } from '@/ui/Misc'
import { Drawer } from '@/ui/Overlay'
import { cn } from '@/ui/cn'

/** 每一段的标题（i18n key）。加新的段时在这里加一行，页面骨架不用动。 */
const SECTION_TITLE: Record<InboxSectionId, string> = { now: 'inbox.sections.now', review: 'inbox.sections.review', later: 'inbox.sections.later' }

/** 从通知点进来：定位这个会话最早的一条待答复请求（推送只带类别、节点和会话，不带请求 id）。 */
export interface InboxLocate {
  node: string
  session?: string
  todo?: string
}

/** ≥ 75rem（1200px）左右分栏；平板（≥ 48rem）详情从右边滑出；手机单栏、行内展开。断点用 rem，和 Tailwind 的 `xl` / `md` 一致。 */
function useInboxMode(): InboxMode {
  const xl = useMediaQuery('(min-width: 75rem)', true)
  const md = useMediaQuery('(min-width: 48rem)', true)
  return xl ? 'split' : md ? 'overlay' : 'inline'
}

const isRequest = (i: InboxItem): i is RequestItem => i.kind === 'permission' || i.kind === 'plan' || i.kind === 'question'

/**
 * 「待处理」（`/inbox`，应用的首页，spec/web.md § 4.11）：所有等用户的事，跨左栏节点过滤器勾选的节点。
 * `active`：页面此刻是否在眼前。手机上这一页常驻、去别的页面时只是藏起来（保留滚动位置和没发出去的输入），藏着时不处理快捷键和焦点。
 * `locate`：从通知点进来的目标；页面读到它就调 `onLocateDone`（把地址里的参数去掉），之后靠自己的状态跟着走。
 */
export function InboxPage({ active = true, locate, onLocateDone }: { active?: boolean; locate?: InboxLocate; onLocateDone?: () => void }) {
  const { t } = useTranslation()
  const model = useInbox()
  const mainItems = useMemo(() => allItems(model), [model])
  const mode = useInboxMode()
  const root = useRef<HTMLDivElement>(null)
  const empty = useRef<HTMLHeadingElement>(null)
  const { actions, dialogs } = useInboxActions()
  const { selected: pickedNodes, toggle } = useNodeFilter()
  const external = useIntegrationInbox(pickedNodes, active)
  const order = useNodes((s) => s.order)
  const setDefer = useUi((s) => s.setDeferHomeNotice)

  // ---- 通知的目标：不受节点过滤器限制（§ 4.13：不在当前选择里的内容照常显示，写明它属于哪里，不自动切换） ----
  const [target, setTarget] = useState<InboxLocate | null>(null)
  const [gone, setGone] = useState<InboxLocate | null>(null)
  const seen = useRef<string | null>(null)
  const resolvedKey = useRef<string | null>(null)
  // 链接打开时的选中版本：节点晚点同步完时，用户在这期间自己选过别的，就不再抢走他的选中
  const versionAtLink = useRef(0)
  const versionNow = useRef(0)
  useEffect(() => {
    if (!locate) {
      seen.current = null
      return
    }
    const id = `${locate.node}:${locate.session ?? locate.todo}`
    if (!active || seen.current === id) return
    seen.current = id
    resolvedKey.current = null
    versionAtLink.current = versionNow.current
    setTarget(locate)
    setGone(null)
    // 参数一读到就从地址里去掉，不管请求有没有到
    onLocateDone?.()
  }, [locate, active, onLocateDone])

  const nodeId = target ? resolveNodeParam(target.node, order) : undefined
  const targetNode = useNodes((s) => (nodeId ? s.byId[nodeId] : undefined))
  const sessions = useSessions((s) => s.list)
  const pending = useSessions((s) => s.pending)
  const twinNodes = useTwin((s) => s.nodes)
  const located = useMemo<InboxItem | null>(() => {
    if (!target || !nodeId) return null
    const m = deriveInbox({ twinQuestions: supportsTwin(nodeId) ? twinQuestions(twinNodes, [nodeId]) : [], sessions, pending, enroll: { items: {}, resolved: {} }, selected: [nodeId], now: Date.now() })
    if (target.todo) return nowItems(m).find((i) => i.kind === 'twin_question' && i.question.todo_id === target.todo) ?? null
    return nowItems(m).filter(isRequest).filter((i) => i.sessionId === target.session).sort((a, b) => a.sinceMs - b.sinceMs)[0] ?? null
  }, [target, nodeId, sessions, pending, twinNodes])
  // 过滤器之外的节点上的那条：放在列表最前面，带说明
  const outside = located && !mainItems.some((i) => i.key === located.key) ? located : null
  const items = useMemo(() => (outside ? [outside, ...mainItems] : mainItems), [outside, mainItems])

  const ready = useNodesSettled()
  const filterMark = useFilterMarks((s) => s.n)
  const sel = useInboxSelection({ items, picked: pickedNodes, filterMark, mode, active, ready, root, empty })
  const { choose } = sel
  versionNow.current = sel.version
  const shown = sel.ghost ? null : (items.find((i) => i.key === sel.selected) ?? null)
  // 平板上详情只在用户操作（点一行、深链接）之后才滑出；窗口缩放带来的自动选中不弹
  const overlayOpen = mode === 'overlay' && sel.explicit && sel.selected !== null
  const detailShown = mode === 'overlay' ? overlayOpen : mode === 'split' ? !!shown : !!shown
  // 页面藏在后面（手机上去了别的页面）时不计时：回到眼前也算「显示的请求换了」，重新锁一小会儿
  // 规则换了版本（`updated_ms`，别处改了文字）也要重新锁：用户确认的是他读过的那一版
  const armed = useArmed(active && detailShown && shown ? (shown.kind === 'rule' ? `${shown.key}@${shown.rule.updated_ms}` : shown.key) : null)

  useInboxKeys({ active, enter: mode !== 'inline', item: shown, armed, selectedKey: sel.selected, move: sel.move, focusDetail: sel.focusDetail, choose })

  useEffect(() => {
    if (!target || resolvedKey.current !== null || !nodeId) return
    if (located) {
      resolvedKey.current = located.key
      // 用户在链接打开之后自己选了别的：不抢走他的选中（条目还在列表里，他想看随时能点）
      if (versionNow.current !== versionAtLink.current) {
        setTarget(null)
        return
      }
      choose(located.key)
      requestAnimationFrame(() => document.querySelector(`[data-inbox-row="${CSS.escape(located.key)}"]`)?.scrollIntoView?.({ block: 'nearest' }))
    } else if (targetNode?.synced && (!target.todo || targetNode.info?.capabilities.twin !== true || !!twinNodes[nodeId]?.value && !twinNodes[nodeId]?.failed)) {
      resolvedKey.current = 'gone'
      setGone(target)
      setTarget(null)
    }
  }, [target, nodeId, located, targetNode?.synced, choose, twinNodes, targetNode?.info?.capabilities.twin])
  // 用户离开了那条请求（选了别的、它没了）：目标放掉。要先看到它被选中过（`choose` 到选中之间隔着一次渲染）
  const reached = useRef(false)
  useEffect(() => {
    const key = resolvedKey.current
    if (!target || !key || key === 'gone') {
      reached.current = false
      return
    }
    if (sel.selected === key) reached.current = true
    else if (reached.current) setTarget(null)
  }, [target, sel.selected])
  // 升级说明先不弹，免得盖住从通知点进来的请求
  useEffect(() => {
    setDefer(!!target || !!gone)
    return () => setDefer(false)
  }, [target, gone, setDefer])

  useMinute()
  const showNode = pickedNodes.length > 1
  const total = nowItems(model).length
  const hasExternal = external.entries.length > 0 || external.navigation.length > 0 || external.warnings.length > 0
  // 外部任务用对话框处理，只有外部收件时可以把列表居中。
  const splitLayout = mode === 'split' && (!hasExternal || items.length > 0 || !!(sel.ghost || locate || target || gone))
  const outsideNote = outside ? { onShow: () => toggle(outside.nodeId, true) } : undefined
  const detail = sel.ghost ? <GhostDetail item={sel.ghost.item} hasNext={items.length > 0} onNext={sel.next} replacedBy={!!sel.ghost.replacedBy} leftSelection={sel.ghost.leftSelection} onShow={() => sel.ghost?.replacedBy && choose(sel.ghost.replacedBy)} /> : shown ? <InboxDetail key={shown.key} item={shown} armed={armed} outside={shown.key === outside?.key ? outsideNote : undefined} /> : null

  // 手机上占位出现在选中的那一条原来的位置：序号是在全部条目里的，占位放进它原来所在的那一段（「稍后」的占位不放在「现在」段的末尾）
  const ghostPlace = (() => {
    if (!sel.ghost) return null
    const section = Math.max(0, SECTIONS.indexOf(sel.ghost.item?.section ?? 'now'))
    let offset = outside ? 1 : 0
    for (let n = 0; n < section; n++) offset += model.sections.find((x) => x.id === SECTIONS[n])?.items.length ?? 0
    const len = model.sections.find((x) => x.id === SECTIONS[section])?.items.length ?? 0
    return { section, at: Math.min(Math.max(sel.ghost.index - offset, 0), len) }
  })()

  const renderRow = (item: InboxItem) => (
    <InboxRow key={item.key} item={item} mode={mode} selected={sel.selected === item.key && !sel.ghost} showNode={showNode || item.key === outside?.key} actions={actions} onSelect={sel.select}>
      {mode === 'inline' && sel.selected === item.key && !sel.ghost ? (
        <div className="border-t border-border px-3 py-3" data-testid="inbox-inline-detail">
          {detail}
        </div>
      ) : null}
    </InboxRow>
  )

  return (
    <InboxActiveContext.Provider value={active}>
    <div ref={root} className="flex min-h-0 flex-1 flex-col" data-testid="inbox-page" data-mode={mode}>
      <PageHeader root spaceSwitcher crumbs={[{ label: t('inbox.title') }]} showNodeStatus={false} />
      <div className="flex min-h-0 flex-1">
        <div className={cn('scroll-thin min-h-0 min-w-0 flex-1 overflow-y-auto', splitLayout && 'max-w-[26rem] shrink-0 border-r border-border xl:w-[360px] xl:flex-none')} data-testid="inbox-list">
          <div className="mx-auto max-w-page-narrow space-y-4 p-3 sm:p-4">
            {gone ? <GoneNotice locate={gone} onDismiss={() => setGone(null)} /> : null}
            {target && !located ? <PendingTarget target={target} nodeId={nodeId} onDismiss={() => setTarget(null)} /> : null}
            {outside ? (
              <section aria-label={t('inbox.title')} data-testid="inbox-located">
                <ul className="space-y-2">{renderRow(outside)}</ul>
              </section>
            ) : null}
            {SECTIONS.map((id, sectionIndex) => {
              const section = model.sections.find((s) => s.id === id)
              const rows = section?.items ?? []
              const ghostAt = mode === 'inline' && sel.ghost && ghostPlace?.section === sectionIndex ? ghostPlace.at : -1
              if (rows.length === 0 && ghostAt < 0) return null
              return (
                <section key={id} aria-labelledby={`inbox-${id}`} data-testid={`inbox-section-${id}`}>
                  <h2 id={`inbox-${id}`} className="mb-2 flex items-center gap-2 px-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">
                    {t(SECTION_TITLE[id])}
                    <span className="rounded-full bg-bg-muted px-1.5 py-0.5 text-[0.6875rem] font-medium normal-case text-fg-muted" data-testid={`inbox-count-${id}`}>
                      {rows.length}
                    </span>
                  </h2>
                  <ul className="space-y-2" aria-label={t('inbox.list')}>
                    {rows.flatMap((item, n) => [...(ghostAt === n && sel.ghost ? [<li key="ghost" className="rounded-lg border border-border">{detail}</li>] : []), renderRow(item)])}
                    {ghostAt >= rows.length && sel.ghost ? <li key="ghost" className="rounded-lg border border-border">{detail}</li> : null}
                  </ul>
                </section>
              )
            })}
            <IntegrationInboxList entries={external.entries} warnings={external.warnings} navigation={external.navigation} onNavigate={external.navigate} onChange={external.refresh} active={active} />
            {total === 0 && external.entries.length === 0 && !external.navigation.length && !external.incomplete && !outside && !(mode === 'inline' && sel.ghost) ? <EmptyInbox ref={empty} nodes={pickedNodes} ready={ready} active={active} /> : null}
            <InProgress sessions={model.inProgress} todos={model.inProgressTodos} showNode={showNode} />
          </div>
        </div>
        {splitLayout ? (
          <div className="scroll-thin min-w-0 flex-1 overflow-y-auto p-6" data-testid="inbox-detail-pane">
            <div className="mx-auto max-w-page-narrow">{detail ?? <p className="text-sm text-fg-subtle">{items.length > 0 ? t('inbox.pickOne') : ''}</p>}</div>
          </div>
        ) : null}
      </div>
      {mode === 'overlay' ? (
        <Drawer
          side="right"
          open={overlayOpen}
          onOpenChange={(open) => !open && sel.clear()}
          title={t('inbox.title')}
          closeLabel={t('inbox.closeDetail')}
          className={OVERLAY_CLASS}
          width="w-[min(36rem,92vw)]"
          // 关掉时焦点由页面自己放（当前选中的那一行、「没有等你的事」）：别让 Radix 把它还给已经不在的那一行
          onCloseAutoFocus={sel.onDrawerCloseFocus}
        >
          <div className="scroll-thin min-h-0 flex-1 overflow-y-auto p-4 pt-12" data-testid="inbox-overlay">
            {detail}
          </div>
        </Drawer>
      ) : null}
      {dialogs}
    </div>
    </InboxActiveContext.Provider>
  )
}

/**
 * 「没有等你的事」。Logo 的一次性动效（`.moment-pop`）在这一块出现时播一次：列表刚被清空，或进页面时本来就是空的。
 * 要等节点同步定下来（启动时缓存还没对上之前的「空」不算数）、页面在眼前（手机上藏在后面时不播，回到眼前再播）；
 * 播过之后 class 留着，重渲染不会重播。下面一句是今天的小结（`features/inbox/today.ts`），没有可说的数字时换回原来的说明。
 */
function EmptyInbox({ ref, nodes, ready, active }: { ref: Ref<HTMLHeadingElement>; nodes: readonly string[]; ready: boolean; active: boolean }) {
  const { t } = useTranslation()
  const [play, setPlay] = useState(false)
  useEffect(() => {
    if (ready && active) setPlay(true)
  }, [ready, active])
  const list = useSessions((s) => s.list)
  const now = Date.now()
  const sessions = sessionsActiveToday(list, nodes, now)
  const answered = answeredToday(nodes, now)
  const facts = [sessions > 0 ? t('inbox.today.sessions', { count: sessions }) : null, answered > 0 ? t('inbox.today.answered', { count: answered }) : null].filter((x): x is string => x !== null)
  return (
    <div className="flex flex-col items-center gap-2 px-4 py-10 text-center" data-testid="inbox-empty">
      <Logo withWord={false} markClassName={cn('size-9', play && 'moment-pop')} />
      <h2 ref={ref} tabIndex={-1} className="text-base font-semibold focus:outline-none focus-visible:underline">
        {t('inbox.empty')}
      </h2>
      {facts.length > 0 ? (
        <p className="max-w-sm text-sm text-fg-muted" data-testid="inbox-today">
          {t('inbox.today.line', { facts: facts.join(' · ') })}
        </p>
      ) : (
        <p className="max-w-sm text-sm text-fg-subtle">{t('inbox.emptyBody')}</p>
      )}
    </div>
  )
}

function DismissButton({ onClick }: { onClick: () => void }) {
  const { t } = useTranslation()
  return (
    <button type="button" onClick={onClick} aria-label={t('common.dismiss')} className="grid size-8 shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover max-md:size-11">
      <X className="size-4" aria-hidden />
    </button>
  )
}

function GoneNotice({ locate, onDismiss }: { locate: InboxLocate; onDismiss: () => void }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const nodeId = resolveNodeParam(locate.node, order)
  return (
    <div className="flex items-start gap-2 rounded-lg border border-border bg-bg-subtle px-3 py-2.5 text-sm" role="status" data-testid="inbox-gone">
      <div className="min-w-0 flex-1">
        <p className="font-medium">{t('inbox.requestGone')}</p>
        <p className="text-fg-muted">{t('inbox.requestGoneBody')}</p>
        {nodeId && locate.session ? (
          <Link to="/n/$node/s/$session" params={{ node: shortNodeId(nodeId, order), session: locate.session }} className="mt-1 inline-block font-medium text-accent-text hover:underline">
            {t('inbox.openSession')}
          </Link>
        ) : null}
      </div>
      <DismissButton onClick={onDismiss} />
    </div>
  )
}

/**
 * 通知的目标还没找到：节点这个浏览器不认识 / 还没解锁（给解锁和配对的入口）；认识但还没连上、没同步完（等它，
 * 同步完之后要么找到、要么说已经处理了）。
 */
function PendingTarget({ target, nodeId, onDismiss }: { target: InboxLocate; nodeId: string | undefined; onDismiss: () => void }) {
  const { t } = useTranslation()
  const name = useNodes((s) => (nodeId ? s.byId[nodeId]?.name : undefined))
  const conn = useNodes((s) => (nodeId ? s.byId[nodeId]?.conn : undefined))
  const failed = useTwin((s) => !!nodeId && !!target.todo && s.nodes[nodeId]?.failed === true)
  const mismatch = useNodes((s) => (nodeId ? s.byId[nodeId]?.versionMismatch : false))
  return (
    <div className="flex items-start gap-2 rounded-lg border border-border bg-bg-subtle px-3 py-2.5 text-sm" role="status" data-testid={nodeId ? 'inbox-connecting' : 'inbox-unknown-node'}>
      <div className="min-w-0 flex-1">
        {nodeId ? (
          <>
            {failed && conn === 'ready' ? <p role="alert">{t('twin.loadFailed')} <Button onClick={() => nodeId && void syncTwin(nodeId)}>{t('todos.retry')}</Button></p> : <p>{mismatch ? t('errors.rpc.protocol_mismatch') : conn === 'peer_offline' ? t('inbox.nodeOffline', { node: name ?? target.node }) : conn === 'noise_failed' ? t('inbox.nodeNeedsPairing', { node: name ?? target.node }) : t('inbox.connecting', { node: name ?? target.node })}</p>}
            {conn === 'noise_failed' ? (
              <Link to="/unlock/$node" params={{ node: target.node }} className="inline-flex min-h-8 items-center font-medium text-accent-text hover:underline max-md:min-h-11">
                {t('inbox.unlockNode')}
              </Link>
            ) : null}
          </>
        ) : (
          <>
            <p>{t('inbox.unknownNode')}</p>
            <p className="mt-1 flex flex-wrap gap-x-4">
              <Link to="/unlock/$node" params={{ node: target.node }} className="inline-flex min-h-8 items-center font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="inbox-unlock">
                {t('inbox.unlockNode')}
              </Link>
              <Link to="/pair" className="inline-flex min-h-8 items-center font-medium text-accent-text hover:underline max-md:min-h-11">
                {t('inbox.pairNode')}
              </Link>
            </p>
          </>
        )}
      </div>
      <DismissButton onClick={onDismiss} />
    </div>
  )
}

/**
 * 「进行中」里清单项那一行的第二行。运行停在自己会恢复的暂停上时，写原因和恢复时刻，不写「agent 在处理」：
 * 这句短写排在项目前面，窄屏最多换两行；带完整日期时间的整句在悬停提示和读屏里。
 */
function InProgressTodoMeta({ todo, nodeName }: { todo: ViewTodo; nodeName: string | undefined }) {
  const { t, i18n } = useTranslation()
  const resume = useResumeNotice(todo, t, i18n.language)
  const time = formatRelative(todo.updated_ms, i18n.language)
  const project = [todo.project, nodeName].filter((part): part is string => !!part)
  if (!resume) return <span className="block truncate text-xs text-fg-subtle">{[...project, t('todos.activity.working'), time].join(' · ')}</span>
  const full = [...project, resume.when, resume.reason, time].join(' · ')
  return (
    <span className="block text-xs text-fg-subtle" title={full}>
      <RowLineParts parts={[resume.short, ...project, time]} />
      <span className="sr-only">{full}</span>
    </span>
  )
}

/** 「进行中」：平时折叠成一行（数量），不和等用户的事抢位置；展开列出还在跑的会话。标了「完成后提醒」的写明。 */
function InProgress({ sessions: allSessions, todos, showNode }: { sessions: SessionItem[]; todos: ViewTodo[]; showNode: boolean }) {
  const { t, i18n } = useTranslation()
  useMinute()
  const [open, setOpen] = useState(false)
  const nodes = useNodes((s) => s.byId)
  const order = useNodes((s) => s.order)
  // 清单项在这里有自己的一行：它派出的、还在跑的会话不再重复列（那一行点进去就是那一项，会话在它的「经过」里）
  const covered = new Set(todos.map((t) => `${t.node_id}:${t.id}`))
  const isCovered = (s: SessionItem): boolean => !!s.todo_id && covered.has(`${s.node_id}:${s.todo_id}`)
  const sessions = allSessions.filter((s) => !isCovered(s))
  // 被收进清单项那一行的会话如果标了「完成后提醒」，那个标记要留在那一行上
  const armedTodos = new Set(allSessions.filter((s) => isCovered(s) && isArmed(s)).map((s) => `${s.node_id}:${s.todo_id}`))
  const count = sessions.length + todos.length
  if (count === 0) return null
  return (
    <section data-testid="inbox-in-progress" aria-label={t('inbox.inProgress')}>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={open ? 'inbox-in-progress-list' : undefined}
        onClick={() => setOpen((v) => !v)}
        className="flex min-h-11 w-full items-center gap-2 rounded-lg px-2 text-left text-sm text-fg-muted hover:bg-bg-hover"
        data-testid="inbox-in-progress-toggle"
      >
        <ChevronRight className={cn('size-4 shrink-0 transition-transform', open && 'rotate-90')} aria-hidden />
        <span className="font-medium">{t('inbox.inProgress')}</span>
        <span className="rounded-full bg-bg-muted px-1.5 py-0.5 text-xs" data-testid="inbox-in-progress-count">
          {count}
        </span>
      </button>
      {open ? (
        <ul id="inbox-in-progress-list" className="mt-1 space-y-1">
          {todos.map((todo) => (
            <li key={`todo:${todo.node_id}:${todo.id}`}>
              <Link
                to="/todos/$node/$todo"
                params={{ node: shortNodeId(todo.node_id, order), todo: todo.id }}
                className="flex min-h-11 items-center gap-2 rounded-lg px-2 py-1.5 text-sm hover:bg-bg-hover"
                data-testid="inbox-in-progress-todo"
              >
                <ListChecks className="size-4 shrink-0 text-fg-muted" aria-hidden />
                <span className="min-w-0 flex-1">
                  <span className="block truncate">{cleanOneLine(todo.title, 120)}</span>
                  <InProgressTodoMeta todo={todo} nodeName={showNode ? nodes[todo.node_id]?.name : undefined} />
                </span>
                {armedTodos.has(`${todo.node_id}:${todo.id}`) ? <Chip tone="info">{t('inbox.willRemind')}</Chip> : null}
              </Link>
            </li>
          ))}
          {sessions.map((s) => (
            <li key={s.id}>
              <Link
                to="/n/$node/s/$session"
                params={{ node: shortNodeId(s.node_id, order), session: s.id }}
                className="flex min-h-11 items-center gap-2 rounded-lg px-2 py-1.5 text-sm hover:bg-bg-hover"
                data-testid="inbox-in-progress-row"
                data-armed={isArmed(s) ? 'true' : undefined}
              >
                <SessionDot status={displayStatus(s)} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate">{s.title || s.id}</span>
                  <span className="block truncate text-xs text-fg-subtle">{[s.project, showNode ? nodes[s.node_id]?.name : undefined, t(`status.session.${displayStatus(s)}`), formatRelative(s.updated_at_ms, i18n.language)].filter(Boolean).join(' · ')}</span>
                </span>
                {isArmed(s) ? <Chip tone="info">{t('inbox.willRemind')}</Chip> : null}
              </Link>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  )
}
