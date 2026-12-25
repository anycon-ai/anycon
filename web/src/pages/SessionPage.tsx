import { useCallback, useEffect, useMemo, useState } from 'react'
import { useNavigate, useRouter } from '@tanstack/react-router'
import { FileDiff, Flag, Globe, MessageSquare, PanelRight, PanelRightClose, ShieldAlert } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import type { Project } from '@/protocol'
import { SettingsControls } from '@/components/SettingsControls'
import { Composer, type ComposerOptionsControl } from '@/components/Composer'
import { autoModeUnavailable, localizeAgentMode } from '@/features/mirror/agent'
import { PageHeader } from '@/components/PageHeader'
import { ConnectionIcon, SessionStatusIcon, sessionTone } from '@/components/StatusDot'
import { connectionTone } from '@/components/useConnectionLabel'
import { attachmentSupport } from '@/features/attachments/support'
import { sessionWorkDir } from '@/features/files/paths'
import { discardRefs, restoreAttachments } from '@/features/attachments/composerUploads'
import { describeAttachmentFailure, describeAttachNotice } from '@/features/attachments/errors'
import { allowAccountSwitch, archiveSession, cancelTurn, catchUp, closeSession, deleteSession, loadHistoryTo, loadOlder, needsReupload, openSession, renameSession, restartSession, resendUnsent, sendMessage, setFollowUp, unarchiveSession, type SendOutcome } from '@/features/session/actions'
import { downloadText, exportMarkdown } from '@/features/session/export'
import { isRunning, useDeviceLabel, useRespondPermission, useSessionData, useSessionSettings } from '@/features/session/hooks'
import { isActiveStatus } from '@/features/session/group'
import { isFollowUp } from '@/features/session/marks'
import { useMarkRead } from '@/features/session/useMarkRead'
import { useLiveTurnEnd } from '@/features/session/liveTurn'
import { primeChimeOnGesture } from '@/features/session/feedback'
import { activeOptions } from '@/features/settings/resolve'
import { latestSyncBlock, pendingPermissions, type UserBlock } from '@/features/session/reducer'
import { backgroundCommands, isTurnActive, processGone, subagentRows } from '@/features/session/subagents'
import { backgroundTaskCount, runningTasks, tasksLive } from '@/features/session/tasks'
import { previewAvailable, previewDirAvailable, usePreviewTemplate } from '@/features/preview/availability'
import { PreviewView } from '@/features/preview/PreviewView'
import { ApprovalBanner } from '@/components/ApprovalBanner'
import { SelectionCapture } from '@/features/todos/ui/SelectionCapture'
import { ArchivedBar } from '@/features/session/ui/ArchivedBar'
import { CreatedByOrigin } from '@/features/session/ui/CreatedByOrigin'
import { ForkIcon } from '@/features/session/ui/ForkIcon'
import { FollowUpBar, FollowUpChip, FollowUpToggle } from '@/features/session/ui/FollowUp'
import { useInjectedRules } from '@/features/rules/useInjectedRules'
import { ExtractMenu } from '@/features/rules/ui/ExtractMenu'
import { ForkDialog } from '@/features/session/ui/ForkDialog'
import { RewindDialog } from '@/features/session/ui/RewindDialog'
import { ForkOrigin } from '@/features/session/ui/ForkOrigin'
import { InfoPanel } from '@/features/session/ui/InfoPanel'
import { BackgroundTasksChip } from '@/features/session/ui/Tasks'
import { TodoOriginLink } from '@/features/todos/ui/TodoOrigin'
import { BranchChip } from '@/features/worktree/BranchChip'
import { ChangesTab } from '@/features/worktree/ChangesTab'
import { describeArchiveError, describeGitError, describeUnarchiveError } from '@/features/worktree/errors'
import { refreshGitStatus, syncBase } from '@/features/worktree/git'
import { resolveConflictsMessage } from '@/features/worktree/messages'
import { sendQuickMessage } from '@/features/worktree/quick'
import { useGitRefresh } from '@/features/worktree/useGitRefresh'
import { MessageList } from '@/features/session/ui/MessageList'
import { SessionFilesProvider, useSessionFiles } from '@/features/session/ui/LocalFiles'
import { WorkDirContext } from '@/features/session/ui/workDirContext'
import { ToolFilesContext, type ToolFiles } from '@/features/session/ui/toolFilesContext'
import { useAgentUsage } from '@/features/usage/model'
import { TaskControlContext, type TaskControl } from '@/features/session/ui/taskControlContext'
import { describeError, describeMarkError } from '@/lib/errors'
import { unreachableReason, unreachableText } from '@/lib/unreachable'
import { useCurrentNode, useNodeParam } from '@/lib/nav'
import { useIsPhone, useMediaQuery } from '@/lib/useMediaQuery'
import { usePageTitle } from '@/lib/pageTitle'
import { pendingMessages, useDrafts } from '@/stores/drafts'
import { useGitEntry } from '@/stores/git'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { toast, useUi } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { MenuItem, MenuLabel, MenuRadioGroup, MenuRadioItem, MenuSeparator } from '@/ui/Menu'
import { Chip, EmptyState, Segmented, Skeleton, Spinner, type SegmentedOption } from '@/ui/Misc'
import { Drawer, Dialog } from '@/ui/Overlay'

type MainView = 'chat' | 'changes' | 'preview'

/** 发送被 daemon 拒绝时 toast 里的那句话。 */
function failedText(reason: SendOutcome['reason'], t: TFunction): string {
  if (reason === 'archived') return t('session.archivedHint')
  return describeAttachmentFailure(reason, t) ?? t('message.failed')
}

/** 还没有项目列表时用的空列表（引用稳定：消息的 Markdown 是 memo 的）。 */
const NO_PROJECTS: Project[] = []

/**
 * `focusSeq`：URL 的 `?seq=`，搜索命中带来的事件 seq（spec/web.md § 9）。会话第一次同步完之后，把历史往前加载到那个 seq、
 * 切回「聊天」视图、滚到那条消息并高亮，然后把 `?seq=` 从地址里去掉（刷新或重新渲染不会再滚一遍）。
 */
export function SessionPage({ sessionId, focusSeq: wantedSeq, openView }: { sessionId: string; focusSeq?: number; /** URL 的 `?view=changes`：直接打开「改动」视图。 */ openView?: 'changes' }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const router = useRouter()
  const { nodeId, entry } = useCurrentNode()
  const nodeParam = useNodeParam(nodeId)
  const { summary, open } = useSessionData(sessionId)
  // 断点用 rem，和 Tailwind 的 `xl`（75rem）、`sm`（40rem）一致：浏览器默认字号不是 16px 时两边也不会错开
  const xl = useMediaQuery('(min-width: 75rem)', true)
  // 手机（< sm）：顶栏只留标题、会话状态点和「⋯」，视图切换、完成后提醒、信息面板都收进「⋯」
  const phone = !useMediaQuery('(min-width: 40rem)', true)
  // 手机（spec/web.md § 4.6 的定义）：输入框平时收成右下角的「＋」（ADR-81）
  const phoneComposer = useIsPhone()
  const [composerCollapsed, setComposerCollapsed] = useState(false)
  const panelOpen = usePrefs((s) => s.infoPanelOpen)
  const setPrefs = usePrefs((s) => s.set)
  const rightDrawer = useUi((s) => s.rightDrawerOpen)
  const setRightDrawer = useUi((s) => s.setRightDrawer)
  // 宽屏时右侧面板内联显示、抽屉被卸载；不清掉状态的话，窗口再拖窄抽屉会自己弹出来
  useEffect(() => {
    if (xl) setRightDrawer(false)
  }, [xl, setRightDrawer])
  const draft = useDrafts((s) => s.byKey[sessionId])
  const inflight = useDrafts((s) => s.inflight)
  const loadDraft = useDrafts((s) => s.load)
  const deviceLabel = useDeviceLabel(nodeId)
  const pendingReqs = useSessions((s) => s.pending)
  const [loadingOlder, setLoadingOlder] = useState(false)
  // 已经重发过的「可能没有送达」的消息（原消息的 id）
  const [resent, setResent] = useState<ReadonlySet<string>>(new Set())
  const [renameOpen, setRenameOpen] = useState(false)
  const [focusToken, setFocusToken] = useState(0)
  const [scrollTo, setScrollTo] = useState<string | null>(null)
  // 搜索命中定位：`finding` = 正在往前加载历史；`focusSeq` 交给消息列表去滚动和高亮，它处理完就清掉
  const [focusSeq, setFocusSeq] = useState<number | null>(null)
  const [finding, setFinding] = useState(false)
  const [announce, setAnnounce] = useState('')
  // 主区显示聊天、「改动」还是「预览」（只对这个会话；切到别的会话回到聊天）。「改动」「预览」都是整页大小的视图，不挤在右栏里
  const [mainChoice, setMainChoice] = useState<{ sessionId: string; view: MainView } | null>(null)
  const [mergeBusy, setMergeBusy] = useState(false)
  const [unarchiving, setUnarchiving] = useState(false)
  const gitEntry = useGitEntry(sessionId)
  const previewTemplate = usePreviewTemplate()

  // `?view=changes`：打开「改动」视图，然后把参数从地址里去掉（刷新不会再切一遍）
  useEffect(() => {
    if (!openView || !nodeId) return
    setMainChoice({ sessionId, view: openView })
    void navigate({ to: '/n/$node/s/$session', params: { node: nodeParam, session: sessionId }, search: {}, replace: true })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openView, nodeId, sessionId])

  useEffect(() => {
    if (!nodeId) return
    void loadDraft(sessionId)
    void openSession(nodeId, sessionId)
    return () => {
      void closeSession(nodeId, sessionId)
    }
  }, [nodeId, sessionId, loadDraft])

  const phase = open?.phase
  const catchingUp = open?.catchingUp
  useEffect(() => {
    // 等第一次同步完（追赶中的历史会盖掉我们刚并进去的）
    if (wantedSeq === undefined || !nodeId || !phase || phase === 'loading' || catchingUp) return
    let cancelled = false
    // 去掉地址里的 ?seq= 不是换页：resetScroll: false 让路由不做滚动恢复。否则它会把跳转前记下的滚动位置
    // 盖到消息列表刚定位好的位置上（列表滚动的 scroll 事件下一帧才到，路由这时还没记下新位置）
    const clearParam = (): void => void navigate({ to: '/n/$node/s/$session', params: { node: nodeParam, session: sessionId }, search: {}, replace: true, resetScroll: false })
    setMainChoice({ sessionId, view: 'chat' })
    if (phase === 'error') {
      clearParam()
      return
    }
    setFinding(true)
    loadHistoryTo(sessionId, wantedSeq)
      .then((r) => {
        if (r === 'too_far') toast.info(t('session.messageTooFar'))
        return true
      })
      .catch((e: unknown) => {
        toast.error(describeError(e, t))
        return false
      })
      .then((ok) => {
        if (cancelled) return
        setFinding(false)
        if (ok) setFocusSeq(wantedSeq)
        clearParam()
      })
    return () => {
      cancelled = true
      setFinding(false)
    }
  }, [wantedSeq, nodeId, nodeParam, sessionId, phase, catchingUp, navigate, t])

  const view = open?.view
  // 标签页标题用会话标题（还没有标题时不覆盖）
  usePageTitle(view?.title || summary?.title)
  const status = (open?.watching ? view?.status ?? summary?.status : summary?.status ?? view?.status) ?? 'idle'
  const running = isRunning(status)
  const lastDisconnect = status === 'interrupted' ? view?.blocks.findLast((block) =>
    block.type === 'user' || (block.type === 'notice' && (block.code === 'agent_disconnected' || block.code === 'agent_unavailable')),
  ) : undefined
  const mirrorOffline = lastDisconnect?.type === 'notice' && lastDisconnect.code === 'agent_disconnected'
  // 主 turn 结束后 agent 进程里还在跑的后台任务（后台 subagent、后台命令）。旧 daemon 不发这个字段，按 0 处理
  const backgroundTasks = summary?.background_tasks ?? 0
  const offline = entry?.conn !== 'ready'
  // 没就绪不等于节点离线：可能是这个浏览器连不上 hub，也可能还在连接
  const unreachable = unreachableReason(entry?.conn)
  // 已归档的会话不能 `send`（daemon 回 `invalid` / `archived`）：输入框换成「已归档 · 取消归档」，也不再给「重试这一轮」
  const archived = !!summary?.archived
  const agent = entry?.agents.find((a) => a.id === summary?.agent)
  const accountUsage = useAgentUsage(nodeId, agent)
  // 标了「完成后提醒」（spec/web.md § 4.6.1）
  const followUp = !!summary && isFollowUp(summary)
  // 未读水位：开着会话页、会话停下来之后，把看到的位置报给 daemon（未读小红点据此消失）
  useMarkRead({ nodeId, sessionId, lastSeq: view?.lastSeq, settled: !running, ready: open?.phase === 'ready' && !offline })
  const [followUpBusy, setFollowUpBusy] = useState(false)
  // 分叉对话框：`atTurn` 缺省是从会话末尾分叉（「⋯」菜单、最后一轮的分叉按钮），否则是更早那一轮的 `turn_id`
  const [forkFrom, setForkFrom] = useState<{ atTurn?: number } | null>(null)
  const [rewindTarget, setRewindTarget] = useState<{ sessionId: string; block: Pick<UserBlock, 'messageId' | 'content'> } | null>(null)
  const changeFollowUp = (on: boolean): void => {
    if (!nodeId) return
    setFollowUpBusy(true)
    setFollowUp(nodeId, sessionId, on)
      .catch((e: unknown) => toast.error(describeMarkError(e, t)))
      .finally(() => setFollowUpBusy(false))
  }

  // git（ADR-34）：节点支持，并且会话在 worktree 里，或者它的项目是 git 仓库
  const worktree = summary?.worktree ?? null
  const projectMeta = summary?.project ? entry?.projects.find((p) => p.name === summary.project) : undefined
  const gitAvailable = !!entry?.info?.capabilities.worktree && (!!worktree || !!projectMeta?.git)
  // worktree 还没建好 / 已经删了 / 目录不见了的时候 cwd 不可用，不去拉
  const wtUsable = !worktree || worktree.state === 'active' || worktree.state === 'kept'
  useGitRefresh({ nodeId, sessionId, enabled: gitAvailable && wtUsable && !offline })

  // 用户看着时结束的 turn：收尾行的对勾描一遍，按偏好响一声 / 震一下。提示音开着时在第一次点按里解锁音频
  const liveFinish = useLiveTurnEnd(open)
  const turnSound = usePrefs((s) => s.turnSound)
  useEffect(() => (turnSound ? primeChimeOnGesture() : undefined), [turnSound])

  // turn 结束时给读屏播一句（token 级增量不播报）
  const [prevRunning, setPrevRunning] = useState(running)
  useEffect(() => {
    if (prevRunning && !running) setAnnounce(t('session.turnFinished'))
    setPrevRunning(running)
  }, [running, prevRunning, t])

  const baseSettings = view?.settings ?? summary?.settings
  const injectedRules = useInjectedRules(nodeId, sessionId, summary?.todo_id, baseSettings?.system_prompt_append)
  const { selection, onChange, pending: pendingSettings } = useSessionSettings({ nodeId: nodeId ?? '', sessionId, agent, running, baseSettings, offline })

  const seen = useMemo(() => new Set(view?.blocks.filter((b) => b.type === 'user').map((b) => (b.type === 'user' ? b.messageId : '')) ?? []), [view?.blocks])
  const pending = useMemo(() => pendingMessages(draft, inflight, sessionId, seen), [draft, inflight, sessionId, seen])
  // `task` 事件的快照：会话没在跑、daemon 也没报后台任务时，历史里停在「运行中」的永远不会再变（显示成「已停止」，不计入后台任务）
  const tasksMayProgress = tasksLive(status, backgroundTasks)
  const subagents = useMemo(() => subagentRows(view?.blocks ?? [], status, tasksMayProgress), [view?.blocks, status, tasksMayProgress])
  const bgCommands = useMemo(() => backgroundCommands(view?.blocks ?? [], status, tasksMayProgress), [view?.blocks, status, tasksMayProgress])
  const liveTasks = useMemo(() => runningTasks(view?.blocks ?? [], tasksMayProgress), [view?.blocks, tasksMayProgress])
  const backgroundCount = backgroundTaskCount(liveTasks.length, backgroundTasks)

  const modelLabel = useCallback((id: string) => agent?.models?.find((m) => m.id === id)?.label ?? id, [agent])
  const modeLabel = useCallback((id: string) => {
    const mode = agent?.modes?.find((m) => m.id === id)
    return agent && mode ? localizeAgentMode(t, agent, mode).label : id
  }, [agent, t])
  const isDangerousMode = useCallback((id: string) => agent?.modes?.find((m) => m.id === id)?.risk === 'dangerous', [agent])

  // recoverable 错误的「重试」：把这个会话最后一条用户消息再发一次（daemon 会 resume 并重新跑这一轮）
  const onRetryTurn = useCallback(() => {
    if (!nodeId) return
    const last = view?.blocks.findLast((b) => b.type === 'user')
    if (!last || last.type !== 'user') return
    void sendMessage(nodeId, sessionId, last.content, last.attachments).then((r) => {
      if (r.state === 'failed') toast.error(failedText(r.reason, t))
    })
  }, [nodeId, sessionId, view?.blocks, t])
  // 换了登录账号、agent 不肯续接时：人确认之后再重试
  const onAllowAccountSwitch = useCallback(() => {
    if (!nodeId) return
    allowAccountSwitch(nodeId, sessionId).then(onRetryTurn, (e: unknown) => toast.error(describeError(e, t)))
  }, [nodeId, sessionId, onRetryTurn, t])

  // 「可能没有送达」的消息上的「重发」：用新的 message_id 把同样的内容和附件引用再发一遍（附件已经属于这个会话，daemon 允许在同一个会话里复用）。
  // 不会自动重发（可能重复），由用户点。交给 sendMessage 之后原消息就固定显示「已重发」：发送失败或没发出去时，新消息自己有
  // 「失败 / 未发送」气泡和它的「重试」，不在原消息上再给第二个入口（两边都点会发两遍）
  const onResendMessage = useCallback(
    (block: UserBlock) => {
      if (!nodeId) return
      setResent((s) => new Set(s).add(block.messageId))
      void sendMessage(nodeId, sessionId, block.content, block.attachments).then((r) => {
        if (r.state === 'failed') toast.error(failedText(r.reason, t))
      })
    },
    [nodeId, sessionId, t],
  )

  const { respond: onRespond, responding, settled } = useRespondPermission(nodeId)

  // 工作目录在文件浏览里的路径（只读，docs/spec/web.md § 4.7）；会话还没加载出来时没有
  const workDirFiles = summary ? sessionWorkDir(summary, projectMeta) : null
  // 目录预览（ADR-62）：消息里指向 HTML 的链接、「改动」里 HTML 文件的「以网页打开」都要它
  const dirTemplate = previewDirAvailable(previewTemplate, entry?.info) ? previewTemplate : null
  // 消息里的本地文件链接（web.md § 4.6「本地文件链接」，ADR-62）：按节点上的项目目录解析；HTML 在节点支持目录预览时经预览打开
  const localFiles = useSessionFiles({
    nodeId: nodeId ?? '',
    nodeParam,
    sessionId,
    dirTemplate,
    workDir: workDirFiles,
    projects: entry?.projects ?? NO_PROJECTS,
    primaryRoot: entry?.info?.workspace_roots?.find((r) => r.primary)?.path ?? entry?.workspaceRoot ?? entry?.info?.workspace_root ?? undefined,
  })

  // 「读文件」调用那一行的图片按钮（web.md § 4.6「读文件的图片」）：只在节点支持 `session.read_file` 时给
  const canReadToolFiles = entry?.info?.capabilities.session_read_file === true
  const toolFiles = useMemo<ToolFiles | undefined>(() => (nodeId && canReadToolFiles ? { nodeId, sessionId } : undefined), [nodeId, sessionId, canReadToolFiles])
  // 后台任务的「停止」和「输出」：要 agent 支持、节点在线、agent 进程还在（web.md § 4.6 的 `task`）
  const canControlTasks = agent?.capabilities?.task_control === true && !offline && !processGone(status)
  const taskControl = useMemo<TaskControl | undefined>(() => (nodeId && canControlTasks ? { nodeId, sessionId } : undefined), [nodeId, sessionId, canControlTasks])

  if (!nodeId || !entry) return null

  // 会话不存在（被别的设备删了 / 链接错）
  const gone = open?.phase === 'error' && open.error === 'not_found'
  if (gone || (!summary && entry.synced && open?.phase !== 'loading' && !open?.events.length))
    return (
      <>
        <PageHeader crumbs={[{ label: entry.name, nodeStatus: true, to: { to: '/n/$node', params: { node: nodeParam } } }]} />
        <div className="flex flex-1 items-center justify-center" data-testid="session-gone">
          <EmptyState title={t('session.goneTitle')} action={<Button variant="primary" onClick={() => void navigate({ to: '/n/$node', params: { node: nodeParam } })}>{t('session.goneBack')}</Button>}>
            {t('session.goneBody')}
          </EmptyState>
        </div>
      </>
    )

  const title = view?.title ?? summary?.title ?? sessionId
  const goBack = (): void => {
    if (summary?.project) void navigate({ to: '/n/$node/p/$project', params: { node: nodeParam, project: summary.project } })
    else void navigate({ to: '/n/$node', params: { node: nodeParam } })
  }
  const dangerousMode = agent?.modes?.find((m) => m.id === selection?.mode)?.risk === 'dangerous' ? agent.modes?.find((m) => m.id === selection?.mode) : undefined
  const project = summary?.project
  const projectPath = project ? entry.projects.find((p) => p.name === project)?.path : undefined
  const workDir = projectPath && worktree ? `${projectPath.replace(/\/+$/, '')}/${worktree.path}` : projectPath
  // 「预览」（ADR-39）：hub 配了预览、节点也支持（web.md § 13.1）。和 git 无关，非 git 会话也有
  const previewTemplateOk = previewAvailable(previewTemplate, entry.info) ? previewTemplate : null
  const choice = mainChoice?.sessionId === sessionId ? mainChoice.view : 'chat'
  const mainView: MainView = (choice === 'changes' && gitAvailable) || (choice === 'preview' && previewTemplateOk !== null) ? choice : 'chat'
  const showChanges = mainView === 'changes'
  const showPreview = mainView === 'preview' && previewTemplateOk !== null
  const showFollowUp = followUp && !showChanges && !showPreview && !archived
  // 底部有没有输入框：「改动」「预览」视图和已归档的会话没有
  const composerShown = !showChanges && !showPreview && !archived
  // 手机会话页的输入框可以收成浮动按钮（ADR-81）：待审批横幅放在输入区下面、贴着屏幕底边。浮动按钮和展开后的卡片
  // 都在横幅上沿之上，同一个位置，展开 / 收回的动画衔接，按钮也不盖住横幅里的「查看」
  const bannerBelow = composerShown && phoneComposer
  // 输入框上面那一行：后台任务 chip（低调的一个 chip，有 workflow、后台子 agent / 命令在干活，点开列出；
  // 会话已经 idle 时，结束后 agent 会自己再跑一轮）和「完成后提醒」条
  const aboveComposer =
    backgroundCount > 0 || showFollowUp ? (
      <>
        {backgroundCount > 0 ? (
          <div className="flex min-w-0 items-center" data-testid="background-tasks" data-count={backgroundCount}>
            <BackgroundTasksChip tasks={liveTasks} count={backgroundCount} idle={!running} />
          </div>
        ) : null}
        {showFollowUp ? <FollowUpBar running={isActiveStatus(status) || backgroundTasks > 0} busy={followUpBusy} disabled={offline} onClear={() => changeFollowUp(false)} /> : null}
      </>
    ) : null
  const openChanges = (): void => setMainChoice({ sessionId, view: 'changes' })
  const syncBlock = view ? latestSyncBlock(view.blocks) : null
  const eventConflictFiles = syncBlock?.action === 'sync_conflicts' ? syncBlock.files : undefined
  const gitStatus = gitEntry.status
  const pendingList = (view ? pendingPermissions(view) : []).map((b) => ({ request_id: b.requestId, title: b.title }))
  const fromStore = Object.values(pendingReqs)
    .filter((p) => p.session_id === sessionId && !pendingList.some((x) => x.request_id === p.request_id))
    .map((p) => ({ request_id: p.request_id, title: p.title }))
  const allPending = [...pendingList, ...fromStore]
  const noAgent = !agent
  const blockedReason = noAgent ? t('session.agentMissing', { agent: summary?.agent ?? '' }) : undefined
  // 附件（ADR-35）：节点支持 blob、agent 收图片或任意文件才显示「＋」；节点不在线时禁用并说明
  const attachSupport = attachmentSupport(entry.info, agent)

  // 分支 chip 宽屏放在输入框上方靠右，窄屏和其他选项一起在「⚙」底部弹层里；点了切到「改动」
  const branchChip = () => (gitAvailable ? <BranchChip worktree={worktree} status={gitStatus} onOpen={openChanges} /> : null)
  const uncommitted = gitStatus?.uncommitted ?? 0
  const forkReason = offline ? unreachableText(t, entry.conn, 'fork.offline')
    : !agent?.capabilities?.fork ? t('fork.agentUnsupported')
    : running ? t('fork.busy')
    : undefined
  const showRewind = entry.info?.capabilities.session_rewind && (agent?.capabilities?.rewind || agent?.capabilities?.rewind_files)
  const rewindDisabledReason = offline ? unreachableText(t, entry.conn, 'rewind.offline')
    : running || backgroundTasks > 0 || allPending.length > 0 || (view?.queuedMessages ?? 0) > 0 ? t('rewind.reasons.busy')
    : undefined
  const showFork = !!summary && !!entry.info?.capabilities.session_fork

  const options = (layout: 'inline' | 'stacked', ctl: ComposerOptionsControl) =>
    agent && selection ? (
      <div>
        <SettingsControls
          left={layout === 'stacked' ? branchChip() : undefined}
          agent={agent}
          value={selection}
          onChange={onChange}
          disabled={offline}
          disabledReason={unreachableText(t, entry.conn, 'options.offlineLocked')}
          pending={pendingSettings}
          dangerousForbidden={entry.dangerousForbidden}
          customKey={`${nodeId}:${agent.id}`}
          idPrefix="option"
          layout={layout}
          onInsertCommand={ctl.insertCommand}
        />
      </div>
    ) : null

  const approvalBanner =
    allPending.length > 0 ? (
      <ApprovalBanner
        count={allPending.length}
        title={allPending[0]!.title}
        className={bannerBelow ? 'pb-[calc(0.5rem+env(safe-area-inset-bottom))] keyboard:pb-2' : undefined}
        onReview={() => {
          setMainChoice({ sessionId, view: 'chat' })
          setScrollTo(null)
          setTimeout(() => setScrollTo(allPending[0]!.request_id), 0)
        }}
      />
    ) : null

  const panel = (
    <InfoPanel
      agentLabel={agent?.label ?? summary?.agent ?? ''}
      agentId={summary?.agent ?? agent?.id}
      status={status}
      subagents={subagents}
      backgroundCommands={bgCommands}
      backgroundTasks={backgroundTasks}
      workDir={workDir}
      project={project}
      todoId={summary?.todo_id ?? null}
      injectedRules={injectedRules}
      nodeId={nodeId}
      onOpenWorkDir={workDirFiles === null ? undefined : () => void navigate({ to: '/n/$node/files/$', params: { node: nodeParam, _splat: workDirFiles } })}
      createdAt={summary?.created_at_ms ?? 0}
      options={agent ? activeOptions(agent, baseSettings) : undefined}
      usage={view?.usage ?? { turns: 0, inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, costUsd: null }}
      context={view?.context}
      limits={accountUsage ?? view?.limits}
      activitySeq={view?.lastSeq}
      usageTotals={summary?.usage}
      pending={allPending}
      onFocusPending={(id) => {
        setScrollTo(null)
        setTimeout(() => setScrollTo(id), 0)
        setRightDrawer(false)
      }}
      archived={archived}
      archiveBlocked={running}
      disabled={offline}
      worktree={worktree}
      gitStatus={gitStatus}
      onDisposeOpen={() => {
        if (gitAvailable && wtUsable && !offline) void refreshGitStatus(nodeId, sessionId)
      }}
      onRename={() => setRenameOpen(true)}
      onArchive={(opts) => void archiveSession(nodeId, sessionId, !archived, opts).catch((e: unknown) => toast.error(archived ? describeUnarchiveError(e, t) : describeArchiveError(e, t)))}
      onDelete={(opts) => {
        // daemon 删完（可能还要删 worktree）才返回，这期间用户可能已经去了别的会话或页面：只有还停在这个会话页时才回项目页
        const from = router.state.location.pathname
        deleteSession(nodeId, sessionId, opts)
          .then(() => {
            if (router.state.location.pathname === from) goBack()
          })
          .catch((e: unknown) => toast.error(describeGitError(e, t)))
      }}
      onExport={() => downloadText(`${title.replace(/[^\w.-]+/g, '_').slice(0, 60) || 'session'}.md`, exportMarkdown(title, view?.blocks ?? [], (name, kind) => (kind === 'image' ? t('export.image', { name }) : t('export.file', { name }))))}
      onRestart={() => void restartSession(nodeId, sessionId).catch((e: unknown) => toast.error(describeError(e, t)))}
    />
  )

  // 刚发出的消息（新建会话的第一条也是）不藏在骨架屏后面：历史还没拉回来时先显示它，历史到了排在它前面
  const justSent = pending.some((m) => m.state === 'sending' || m.state === 'accepted' || m.state === 'queued')
  const loading = (!open || (open.phase === 'loading' && (view?.blocks.length ?? 0) === 0)) && !justSent

  // 顶栏的视图开关：「聊天」一直有；「改动」要 git；「预览」要 hub 和节点都支持（只剩「聊天」时不显示开关）
  // 图标是分段项的直接子元素：随指针类型变大小（inline-icons），和别的分段控件一样
  const viewOptions: SegmentedOption<MainView>[] = [
    {
      value: 'chat',
      title: t('session.view.chat'),
      testId: 'main-view-chat',
      label: (
        <>
          <MessageSquare className="size-4" aria-hidden />
          <span className="sr-only sm:not-sr-only">{t('session.view.chat')}</span>
        </>
      ),
    },
    ...(gitAvailable
      ? [
          {
            value: 'changes' as const,
            title: t('session.view.changes'),
            testId: 'main-view-changes',
            label: (
              <>
                <FileDiff className="size-4" aria-hidden />
                <span className="sr-only sm:not-sr-only">{t('session.view.changes')}</span>
                {uncommitted > 0 ? (
                  <span className="rounded-full bg-bg-muted px-1.5 text-[0.6875rem] leading-4 tabular-nums" title={t('git.chipUncommitted', { count: uncommitted })} data-testid="main-view-changes-count">
                    {uncommitted}
                  </span>
                ) : null}
              </>
            ),
          },
        ]
      : []),
    ...(previewTemplateOk !== null
      ? [
          {
            value: 'preview' as const,
            title: t('session.view.preview'),
            testId: 'main-view-preview',
            label: (
              <>
                <Globe className="size-4" aria-hidden />
                <span className="sr-only sm:not-sr-only">{t('session.view.preview')}</span>
              </>
            ),
          },
        ]
      : []),
  ]

  return (
    <SessionFilesProvider value={localFiles}>
      <ToolFilesContext.Provider value={toolFiles}>
      <TaskControlContext.Provider value={taskControl}>
        {/* 工具行和审批卡片里的路径相对这个目录显示（和信息面板的「工作目录」同一个来源） */}
        <WorkDirContext.Provider value={workDir}>
        <SelectionCapture />
        <PageHeader
          root
          // 手机上不单独显示节点状态；没连上时会话状态 chip 说的就是原因，也不再说一遍
          showNodeStatus={!phone && !unreachable}
          crumbs={[
            { label: entry.name, nodeStatus: true, to: { to: '/n/$node', params: { node: nodeParam } } },
            ...(project ? [{ label: project, to: { to: '/n/$node/p/$project', params: { node: nodeParam, project } } }] : []),
            { label: title, onClick: () => setRenameOpen(true), actionLabel: t('info.rename'), testId: 'session-title' },
          ]}
          meta={
            <>
              {viewOptions.length > 1 && !phone ? (
                <Segmented
                  ariaLabel={t('session.view.label')}
                  value={mainView}
                  onChange={(v) => setMainChoice({ sessionId, view: v })}
                  testId="main-view"
                  options={viewOptions}
                  className="gap-0.5 rounded-sm bg-border/90 dark:bg-fg/7"
                  itemClassName="min-h-[calc(var(--control-h)-0.375rem)] rounded px-2.5 font-normal data-[state=on]:font-medium data-[state=on]:inset-ring-0 data-[state=on]:shadow-[0_1px_2px_rgb(0_0_0/0.08)]"
                />
              ) : null}
              {summary?.todo_id ? <TodoOriginLink nodeId={nodeId} todoId={summary.todo_id} className="inline-flex min-w-0 max-w-40 shrink items-center gap-1 rounded-full bg-bg-muted px-2 py-0.5 text-xs font-medium text-fg-muted hover:text-fg max-sm:hidden" /> : null}
              {dangerousMode ? (
                <Chip tone="danger" testId="mode-chip-dangerous" icon={<ShieldAlert className="size-3" aria-hidden />} className="shrink-0 max-sm:hidden">
                  {modeLabel(dangerousMode.id)}
                </Chip>
              ) : null}
              {unreachable ? (
                <Chip tone={connectionTone(entry.conn)} testId="session-status" dataState={entry.conn} dotOnMobile title={unreachableText(t, entry.conn, 'status.unreachable.node')} icon={<ConnectionIcon conn={entry.conn} />} className="shrink-0">
                  <span data-status={unreachable}>{t(`status.unreachable.${unreachable}`)}</span>
                </Chip>
              ) : (
                // 状态各有各的形状（手机上 chip 只剩这个图标），不只靠颜色区分
                <span className="shrink-0" data-testid="session-status" data-status={status}>
                  <Chip tone={sessionTone(status)} title={t(`status.session.${status}`)} icon={<SessionStatusIcon status={status} />} dotOnMobile>
                    {t(`status.session.${status}`)}
                  </Chip>
                </span>
              )}
            </>
          }
          actions={
            <>
              <ExtractMenu key={`${nodeId}:${sessionId}`} nodeId={nodeId} sessionId={sessionId}>
                {phone || showFork ? <>
                  {phone ? (
                    <>
                      {viewOptions.length > 1 ? (
                        <>
                          <MenuLabel>{t('session.view.label')}</MenuLabel>
                          <MenuRadioGroup value={mainView} onValueChange={(v) => setMainChoice({ sessionId, view: v as MainView })}>
                            {viewOptions.map((o) => (
                              <MenuRadioItem key={o.value} value={o.value} testId={`menu-${o.testId ?? o.value}`}>
                                <span className="inline-flex items-center gap-2">
                                  {o.title}
                                  {o.value === 'changes' && uncommitted > 0 ? <span className="rounded-full bg-bg-muted px-1.5 text-[0.6875rem] leading-4 tabular-nums">{uncommitted}</span> : null}
                                </span>
                              </MenuRadioItem>
                            ))}
                          </MenuRadioGroup>
                          <MenuSeparator />
                        </>
                      ) : null}
                      <MenuItem icon={<Flag className={followUp ? 'size-4 shrink-0 fill-current text-info' : 'size-4 shrink-0'} aria-hidden />} disabled={offline || followUpBusy} onSelect={() => changeFollowUp(!followUp)} testId="menu-follow-up">
                        {followUp ? t('followUp.unmark') : t('followUp.mark')}
                      </MenuItem>
                      <MenuItem icon={<PanelRight className="size-4 shrink-0" aria-hidden />} onSelect={() => setRightDrawer(true)} testId="menu-info">
                        {t('info.title')}
                      </MenuItem>
                    </>
                  ) : null}
                  {showFork ? <MenuItem icon={<ForkIcon className="size-4 shrink-0" />} disabled={!!forkReason} hint={forkReason} onSelect={() => setForkFrom({})} testId="menu-session-fork">
                    {t('fork.action')}
                  </MenuItem> : null}
                </> : null}
              </ExtractMenu>
              {phone ? null : (
                <>
                  <FollowUpToggle on={followUp} disabled={offline || followUpBusy} onToggle={() => changeFollowUp(!followUp)} />
                  <Button variant="ghost" size="icon-bar" aria-label={t('info.toggle')} onClick={() => (xl ? setPrefs({ infoPanelOpen: !panelOpen }) : setRightDrawer(true))} data-testid="info-toggle">
                    {xl && panelOpen ? <PanelRightClose className="size-4" /> : <PanelRight className="size-4" />}
                  </Button>
                </>
              )}
            </>
          }
        />
        {!offline && mirrorOffline ? (
          <p role="status" className="border-b border-border bg-bg-muted px-4 py-2 text-sm text-fg-muted" data-testid="mirror-disconnect-status">
            {t('mirror.sessionOffline')}
          </p>
        ) : null}
        {summary?.imported_from ? (
          <div className="border-b border-border bg-bg-muted px-4 py-2 text-sm text-fg-muted" data-testid="native-import-origin">
            <span className="font-medium">{t(summary.imported_from.copy ? 'nativeImport.copyOrigin' : 'nativeImport.takeoverOrigin')}</span>
            {' '}{t('nativeImport.history')}
          </div>
        ) : null}
        {summary?.forked_from ? <ForkOrigin key={`${nodeId}:${summary.forked_from.session_id}`} nodeId={nodeId} nodeParam={nodeParam} source={summary.forked_from} offline={offline} /> : null}
        {summary?.origin_session ? <CreatedByOrigin nodeId={nodeId} nodeParam={nodeParam} originId={summary.origin_session} /> : null}
        <div className="flex min-h-0 flex-1">
          {/* relative：手机上收起的输入框（浮动按钮）绝对定位在这一栏的底部 */}
          <div className="relative flex min-w-0 flex-1 flex-col">
            {showChanges ? (
              <div className="scroll-thin min-h-0 flex-1 overflow-y-auto p-3 md:p-4" data-testid="changes-view">
                <ChangesTab key={sessionId} nodeId={nodeId} sessionId={sessionId} worktree={worktree} running={running} offline={offline} archived={archived} eventConflictFiles={eventConflictFiles} workDir={workDirFiles} dirTemplate={dirTemplate} />
              </div>
            ) : showPreview ? (
              <PreviewView key={sessionId} nodeId={nodeId} sessionId={sessionId} template={previewTemplateOk} offline={offline} />
            ) : loading ? (
              <div className="flex-1 space-y-4 p-6">
                <Skeleton className="ml-auto h-10 w-2/5" />
                <Skeleton className="h-24 w-4/5" />
                <div className="flex justify-center">
                  <Spinner label={t('session.loading')} />
                </div>
              </div>
            ) : (
              <MessageList
                nodeId={nodeId}
                sessionId={sessionId}
                todoOrigin={summary?.todo_id ? <TodoOriginLink nodeId={nodeId} todoId={summary.todo_id} label={t('permission.fromTodo')} testId="permission-todo" className="inline-flex min-w-0 items-center gap-1 text-accent-text hover:underline" /> : undefined}
                blocks={view?.blocks ?? []}
                liveFinish={liveFinish}
                running={running}
                pending={pending}
                hasMoreOlder={open?.hasMoreOlder ?? false}
                oldestSeq={open?.lowSeq}
                loadingOlder={loadingOlder}
                onLoadOlder={(enough) => {
                  setLoadingOlder(true)
                  // 翻页失败（节点离线 / 超时）要让用户看到，而不是留下一个未处理的 rejection
                  loadOlder(sessionId, enough)
                    .catch((e: unknown) => toast.error(describeError(e, t)))
                    .finally(() => setLoadingOlder(false))
                }}
                deviceLabel={deviceLabel}
                respondingIds={responding}
                settledIds={settled}
                onRespond={onRespond}
                onRetryPending={(id) => void resendUnsent(nodeId, sessionId, id)}
                onEditPending={(id) => {
                  const m = draft?.unsent.find((u) => u.message_id === id)
                  if (!m) return
                  const d = useDrafts.getState()
                  d.removeUnsent(sessionId, id)
                  d.setText(sessionId, (d.byKey[sessionId]?.text ? `${d.byKey[sessionId]!.text}\n` : '') + m.content)
                  // 附件放回输入区；已过期的（daemon 回收了）从本地缓存取回字节重新上传
                  if (m.attachments?.length) {
                    void restoreAttachments({ draftKey: sessionId, nodeId, accepted: attachSupport?.images ?? [], files: attachSupport?.files, limits: attachSupport?.limits, notify: (n) => toast.info(describeAttachNotice(n, t)) }, m.attachments, { expired: needsReupload(m.error) }).then(({ lost }) => {
                      if (lost > 0) toast.info(t('message.attachmentLost', { count: lost }))
                    })
                  }
                  setFocusToken((n) => n + 1)
                }}
                onDeletePending={(id) => {
                  const m = draft?.unsent.find((u) => u.message_id === id)
                  // 没发出去的消息删了，它的附件也没人要了
                  if (m?.attachments?.length) discardRefs(nodeId, m.attachments)
                  useDrafts.getState().removeUnsent(sessionId, id)
                }}
                modelLabel={modelLabel}
                modeLabel={modeLabel}
                autoUnavailable={autoModeUnavailable(agent, baseSettings?.mode)}
                isDangerousMode={isDangerousMode}
                onRetryTurn={running || offline || archived ? undefined : onRetryTurn}
                onAllowAccountSwitch={onAllowAccountSwitch}
                onResendMessage={offline || archived ? undefined : onResendMessage}
                onRewind={showRewind ? (block) => setRewindTarget({ sessionId, block }) : undefined}
                onRestoreRewound={showRewind && agent?.capabilities?.rewind_files ? (messageId) => setRewindTarget({ sessionId, block: { messageId, content: '' } }) : undefined}
                rewindDisabledReason={rewindDisabledReason}
                // 每一轮末尾复制按钮旁边的分叉：agent 不支持分叉时不放（「⋯」菜单里那一项照旧带着原因）
                onFork={showFork && agent?.capabilities?.fork ? (atTurn) => setForkFrom(atTurn === undefined ? {} : { atTurn }) : undefined}
                forkAtTurn={!!entry.info?.capabilities.session_fork_at_turn}
                forkDisabledReason={forkReason}
                resentMessageIds={resent}
                activity={isTurnActive(status) ? view?.activity : null}
                tasksLive={tasksMayProgress}
                scrollToRequest={scrollTo}
                focusSeq={focusSeq}
                onFocused={() => setFocusSeq(null)}
                finding={finding}
                bottomInset={composerShown && phoneComposer && composerCollapsed}
                git={
                  worktree
                    ? {
                        // 状态读不到（worktree 不可用）时当作没有合并在进行；还没读到（离线 / 刚进入）时不知道，先显示
                        merging: gitStatus ? gitStatus.merging || gitStatus.conflicts > 0 : wtUsable ? undefined : false,
                        busy: offline || mergeBusy || archived,
                        onResolve: () => void sendQuickMessage(nodeId, sessionId, resolveConflictsMessage(t, worktree.branch, worktree.base), t),
                        onAbort: () => {
                          setMergeBusy(true)
                          syncBase(nodeId, sessionId, { abort: true })
                            .catch((e: unknown) => toast.error(describeGitError(e, t)))
                            .finally(() => setMergeBusy(false))
                        },
                      }
                    : undefined
                }
              />
            )}

            {bannerBelow ? null : approvalBanner}

            {/* 有输入框时这一行交给输入框放（手机上收起时它在浮动按钮左边） */}
            {composerShown || !aboveComposer ? null : <div className="chat-column flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 pt-2">{aboveComposer}</div>}

            <div className="sr-only" aria-live="polite" role="status">
              {announce}
            </div>

            {showChanges ? (
              // 「改动」视图没有输入框：分支 chip 照样留在底部
              gitAvailable ? (
                <div className="shrink-0 border-t border-border px-3 pb-[calc(0.5rem+env(safe-area-inset-bottom))] pt-1.5 md:px-4" data-testid="changes-footer">
                  {branchChip()}
                </div>
              ) : null
            ) : showPreview ? null : archived ? (
              <ArchivedBar
                leading={branchChip()}
                busy={unarchiving}
                disabled={offline}
                running={running}
                onStop={() => void cancelTurn(nodeId, sessionId).catch((e: unknown) => toast.error(describeError(e, t)))}
                onUnarchive={() => {
                  setUnarchiving(true)
                  unarchiveSession(nodeId, sessionId)
                    .catch((e: unknown) => toast.error(describeUnarchiveError(e, t)))
                    .finally(() => setUnarchiving(false))
                }}
              />
            ) : (
              // relative：收起时输入框绝对定位在这一块的底部（横幅在下面时就是横幅的上沿）
              <>
                {/* 键盘上方空间不够时允许这一栏缩小，从底部起滚，给下面的待审批横幅留出位置。 */}
                <div className={composerCollapsed ? 'relative shrink-0' : 'relative shrink-0 keyboard:flex keyboard:shrink keyboard:flex-col-reverse keyboard:overflow-y-auto'}>
                  <Composer
                    key={sessionId}
                    draftKey={sessionId}
                    collapsible={phoneComposer}
                    belowStrip={bannerBelow && !!approvalBanner}
                    onCollapsedChange={setComposerCollapsed}
                    above={aboveComposer}
                    running={running}
                    queueNotice={!agent?.capabilities?.interject}
                    blockedReason={blockedReason}
                    aside={
                      followUp && !gitAvailable ? null : (
                        <>
                          {followUp ? null : <FollowUpChip disabled={offline || followUpBusy} onMark={() => changeFollowUp(true)} />}
                          {branchChip()}
                        </>
                      )
                    }
                    options={agent ? options : undefined}
                    attachments={attachSupport ? { nodeId, accept: attachSupport.images, files: attachSupport.files, limits: attachSupport.limits, disabledReason: offline ? unreachableText(t, entry.conn, 'composer.attachOffline') : undefined } : undefined}
                    focusToken={focusToken}
                    autoFocus
                    onStop={() => void cancelTurn(nodeId, sessionId).catch((e: unknown) => toast.error(describeError(e, t)))}
                    onSend={async (text, attachments) => {
                      const r = await sendMessage(nodeId, sessionId, text, attachments)
                      if (r.state === 'failed') toast.error(failedText(r.reason, t))
                    }}
                  />
                </div>
                {bannerBelow ? approvalBanner : null}
              </>
            )}
          </div>

          {xl && panelOpen ? (
            <aside className="hidden w-80 shrink-0 xl:block" aria-label={t('info.title')}>
              {panel}
            </aside>
          ) : null}
        </div>

        {!xl ? (
          <Drawer side="right" open={rightDrawer} onOpenChange={setRightDrawer} title={t('info.title')} closeLabel={t('common.close')}>
            {panel}
          </Drawer>
        ) : null}

        {rewindTarget?.sessionId === sessionId ? (
          <RewindDialog
            nodeId={nodeId}
            sessionId={sessionId}
            messageId={rewindTarget.block.messageId}
            disabledReason={rewindDisabledReason}
            onClose={() => setRewindTarget(null)}
            onRewound={(result) => {
              if ((useSessions.getState().open[sessionId]?.view.lastSeq ?? 0) < result.seq) {
                void catchUp(nodeId, sessionId)
              }
              if (result.conversation) {
                const drafts = useDrafts.getState()
                const previous = drafts.byKey[sessionId]?.text
                const target = rewindTarget.block.content
                drafts.setText(sessionId, previous && target ? `${target}\n\n${previous}` : target || previous || '')
                setFocusToken((n) => n + 1)
              }
              setRewindTarget(null)
            }}
          />
        ) : null}
        {forkFrom && summary ? (
          <ForkDialog
            nodeId={nodeId}
            source={summary}
            atTurn={forkFrom.atTurn}
            agentModes={agent?.modes}
            branchPrefix={entry.info?.worktree?.branch_prefix}
            worktreeReady={!!entry.info?.capabilities.worktree && (!!worktree || !!projectMeta?.git?.worktree_ready)}
            uncommitted={uncommitted}
            disabledReason={forkReason}
            onClose={() => setForkFrom(null)}
            onCreated={(id) => {
              setForkFrom(null)
              void navigate({ to: '/n/$node/s/$session', params: { node: nodeParam, session: id } })
            }}
          />
        ) : null}
        <RenameDialog
          open={renameOpen}
          onOpenChange={setRenameOpen}
          initial={title}
          onSubmit={async (name) => {
            await renameSession(nodeId, sessionId, name)
          }}
        />
        </WorkDirContext.Provider>
      </TaskControlContext.Provider>
      </ToolFilesContext.Provider>
    </SessionFilesProvider>
  )
}

function RenameDialog({ open, onOpenChange, initial, onSubmit }: { open: boolean; onOpenChange: (v: boolean) => void; initial: string; onSubmit: (name: string) => Promise<void> }) {
  const { t } = useTranslation()
  const [name, setName] = useState(initial)
  useEffect(() => {
    if (open) setName(initial)
  }, [open, initial])
  return (
    <Dialog open={open} onOpenChange={onOpenChange} title={t('info.renameTitle')} closeLabel={t('common.close')}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault()
          const n = name.trim()
          if (!n) return
          onSubmit(n)
            .then(() => onOpenChange(false))
            .catch((err: unknown) => toast.error(describeError(err, t)))
        }}
      >
        <Input value={name} onChange={(e) => setName(e.target.value)} autoFocus aria-label={t('info.renameTitle')} maxLength={200} data-testid="session-rename-input" />
        <div className="flex justify-end">
          <Button type="submit" variant="primary" disabled={!name.trim()}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </Dialog>
  )
}
