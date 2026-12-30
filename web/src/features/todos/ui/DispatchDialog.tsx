import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle } from 'lucide-react'
import type { AgentInfo, FlowRunGetResult, PromptSegment, SessionWorkspace } from '@/protocol'
import { AgentPicker, MirrorAgentLocation } from '@/components/AgentPicker'
import { mirrorAgentProblem, sessionAgentChoices } from '@/features/mirror/agent'
import { DangerousDefaultHint, SettingsControls } from '@/components/SettingsControls'
import { selectionKey, toSessionSettings } from '@/features/settings/resolve'
import { useNewSessionSelection } from '@/features/settings/useNewSessionSelection'
import { StartPoint } from '@/features/worktree/StartPoint'
import { useBranches } from '@/features/worktree/useBranches'
import { refreshProjects } from '@/features/sync/notifications'
import { FlowStartForm } from '@/features/flows/FlowStartForm'
import { FlowPicker } from '@/features/flows/FlowPicker'
import { MAX_RUNS_PER_TODO, noteSendable, reworkError } from '@/features/flows/rework'
import { RecentFlow } from '@/features/flows/RecentFlow'
import { useLibraries } from '@/features/flows/library/store'
import { BUILTIN_FLOW } from '@/features/flows/labels'
import { cleanHintText } from '@/lib/hint'
import { shortNodeId, uuid } from '@/lib/ids'
import { navigateTo } from '@/lib/navigate'
import { unreachableText } from '@/lib/unreachable'
import { readyAgents, useNodes } from '@/stores/nodes'
import { rememberQuietly, usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { countRules, declaresNoPush, describeDispatchError, dispatchTodo, previewDispatch, previewRules } from '../dispatch'
import { useRules } from '@/features/rules/store'
import { useTodoHistory, historyKey } from '../history'
import type { ReworkPhase } from '../reworkDialog'
import { useRunReworkNote } from '../reworkDraft'
import { RpcCallError } from '@/transport/rpcClient'
import { ReworkSent } from './ReworkSent'
import { isHumanSource } from '../source'
import type { ViewTodo } from '../types'
import { cleanOneLine } from '../validate'
import { ReworkChanged, ReworkFields, useDeliveryCommit } from './ReworkFields'
import { PromptSegments } from './StateBits'
import { Select, SelectOption } from '@/ui/Select'

/** 回执丢了的那次派发用的参数，重新打开对话框时恢复。 */
interface Attempt {
  agentId: string
  project: string
  noPush: boolean
  mode: 'worktree' | 'local'
  base: string | null
}

/** 返工模式：对这次做完的运行提修改，开一次新的运行。 */
export interface DispatchRework {
  detail: FlowRunGetResult
  /** 交付的会话。 */
  sessionId?: string
  /** 页面读改动时的 HEAD；现在读到的不一样就按结果变了处理。 */
  reviewedSha?: string
  /** 请求走到哪一步了（`reworkDialog.ts`）。 */
  phase: ReworkPhase
  /** 表单可改时：交付换了，或有了别处开的运行，关掉重看之前不能发。 */
  changed: boolean
  /** 这会儿为什么不能发（重读中、读失败、节点不再支持、清单项关了）。 */
  hold?: string
  holdAction?: ReactNode
  refreshDetail: () => void
  submit: NonNullable<Parameters<typeof FlowStartForm>[0]['rework']>['submit']
  resend: () => void
}

/** 缺了哪个条件就不能派发：给按钮旁边的说明用。 */
export type DispatchBlock = 'offline' | 'noAgent' | 'mirrorUnavailable' | 'noProject' | 'gitPending' | 'noPushUnsupported' | 'rulesLoading'

/**
 * 「让 agent 处理」（spec/web.md § 4.12，docs/spec/daemon.md § 22.6）：agent / 模型 / 权限模式（和新建会话页同一套控件和缺省值）、
 * 项目（这一项没有时必选，派发成功后由 daemon 写回）、工作位置（能开 worktree 的项目缺省新 worktree；不能的写明「直接在项目目录里改，
 * 没有隔离」）、新 worktree 的起点（普通派发和流程共用一个选择）、「不 push、不开 PR」（缺省勾上；所选 agent 做不到时说明，取消勾选才能派发）、能展开看 daemon 将要发出的完整第一条消息。
 * 派发要节点在线（不进待发队列）。带着同一个 `message_id` 重试不会开第二个会话。
 */
export function DispatchDialog({ item, open, onOpenChange, initialFlow: wantedFlow, onStarted, onCloseAutoFocus, rework }: {
  item: ViewTodo
  open: boolean
  onOpenChange: (o: boolean) => void
  /** 打开时就选中的流程（流程库里的「用这份流程」）；不给就从单次会话开始。 */
  initialFlow?: string
  /** 派发成功或流程开始之后（取消关掉时不调）。 */
  onStarted?: () => void
  /** 关掉时的焦点归还，同 `Dialog`。 */
  onCloseAutoFocus?: (e: Event) => void
  /** 给了就只开返工运行：流程预选较早那次的，项目和起点固定。 */
  rework?: DispatchRework
}) {
  const initialFlow = rework ? rework.detail.run.flow_id : wantedFlow
  const { t } = useTranslation()
  const nodeId = item.node_id
  const entry = useNodes((s) => s.byId[nodeId])
  const setLastUsed = usePrefs((s) => s.setLastUsed)
  const agents = readyAgents(entry)
  const choices = sessionAgentChoices(entry)
  const hasMirror = choices.some((candidate) => candidate.host)
  const [agentId, setAgentId] = useState<string | undefined>(undefined)
  const agent: AgentInfo | undefined = choices.find((a) => a.id === agentId) ?? agents[0]
  const offline = entry?.conn !== 'ready'
  const flowSupported = entry?.info?.capabilities.flow === true && item.source?.kind !== 'twin'
  const [flowId, setFlowId] = useState(initialFlow ?? '')
  const routing = entry?.info?.capabilities.flow_routing === true
  const selected = useLibraries(s => s.nodes[nodeId]?.items?.find(item => item.id === flowId))
  const useFlow = flowSupported && !!flowId && (routing || flowId === BUILTIN_FLOW)

  // 较早那次的流程在节点上已经没有了：让人另选
  const libraryItems = useLibraries(s => s.nodes[nodeId]?.items)
  const flowGone = !!rework && (routing ? !!libraryItems && !libraryItems.some(f => f.id === rework.detail.run.flow_id) : rework.detail.run.flow_id !== BUILTIN_FLOW)
  useEffect(() => {
    if (open && flowGone && flowId === rework?.detail.run.flow_id) setFlowId('')
  }, [open, flowGone, flowId, rework?.detail.run.flow_id])

  const flowPicker = useRef<HTMLButtonElement | HTMLSelectElement>(null)
  // 快捷按钮点完就消失：焦点放到它改了的那个下拉上
  const chooseRecentFlow = (id: string): void => {
    setFlowId(id)
    flowPicker.current?.focus()
  }

  useEffect(() => {
    setFlowId(open ? initialFlow ?? '' : '')
  }, [open, initialFlow])

  // 控件里不出现「不 push」这一格：它是下面单独的勾选框
  const controlAgent = useMemo<AgentInfo | undefined>(() => (agent ? { ...agent, options: (agent.options ?? []).filter((o) => o.id !== 'no_push') } : undefined), [agent])
  const { selection, setSelection, dangerousDefault } = useNewSessionSelection(entry, agent)

  const projects = (entry?.projects ?? []).filter((p) => p.missing !== true)
  const [pickedProject, setProject] = useState(item.project ?? '')
  const project = rework ? rework.detail.run.project : pickedProject
  useEffect(() => {
    if (open) setProject(item.project ?? '')
  }, [open, item.id, item.project])
  const projectMeta = entry?.projects.find((p) => p.name === project)
  // 打开时向节点重读一次项目数据：起点下面的话要看当前分支和有没有没提交的改动，而缓存不会随仓库里的改动自己更新。
  // 每次打开只读一次；失败时沿用缓存，什么都不挡
  const projectsRefreshed = useRef(false)
  useEffect(() => {
    if (!open) {
      projectsRefreshed.current = false
      return
    }
    if (offline || projectsRefreshed.current) return
    projectsRefreshed.current = true
    void refreshProjects(nodeId)
  }, [open, offline, nodeId])
  const gitPending = project !== '' && projectMeta?.git_pending === true
  const worktreeReady = !!entry?.info?.capabilities.worktree && projectMeta?.git?.worktree_ready === true
  const [pickedMode, setPickedMode] = useState<'worktree' | 'local'>('worktree')
  const mode: 'worktree' | 'local' = worktreeReady ? pickedMode : 'local'

  const [busy, setBusy] = useState(false)

  // 起点：`null` = 节点的默认基准（请求里不带 `base`）。选择记着是给哪个项目选的，换了项目就作废
  const [baseChoice, setBaseChoice] = useState<{ project: string; base: string } | null>(null)
  const base = baseChoice?.project === project ? baseChoice.base : null
  const chooseBase = (next: string | null): void => setBaseChoice(next === null ? null : { project, base: next })
  // 流程总是开新 worktree，条件和传给 `FlowStartForm` 的一致
  const flowWorktreeReady = worktreeReady && !gitPending && projectMeta?.missing !== true
  const startShown = rework ? false : useFlow ? flowWorktreeReady : worktreeReady && !gitPending && mode === 'worktree'
  // 节点说起点不存在之后加一，让分支列表重读：删掉的分支不再列在可选项里
  const [branchReload, setBranchReload] = useState(0)
  const reloadBranches = (): void => setBranchReload((n) => n + 1)
  const branches = useBranches(nodeId, project, open && !offline && startShown, `${projectMeta?.git?.branch ?? ''}\u0000${branchReload}`, true)
  const startField = startShown ? <StartPoint branches={branches} base={base} onChange={chooseBase} dirty={projectMeta?.git?.dirty === true} disabled={busy} /> : null

  const declared = declaresNoPush(agent)
  const [noPush, setNoPush] = useState(true)
  // 派发有没有带「不 push」：勾着但 agent 做不到时不能发（要先取消勾选，agent 就可以 push 和开 PR）
  const baseBlock: DispatchBlock | null = offline ? 'offline' : agent?.host && (agent.status !== 'ready' || !agent.enabled) ? 'mirrorUnavailable' : agents.length === 0 ? 'noAgent' : project === '' ? 'noProject' : gitPending ? 'gitPending' : noPush && !declared ? 'noPushUnsupported' : null

  // ---- 完整的第一条消息（`todo.dispatch_preview`）：展开时取，这一项变了 / 勾选变了 / 有新结果记进来就重新取 ----
  const [previewOpen, setPreviewOpen] = useState(false)
  const [preview, setPreview] = useState<{ text: string | null; segments: PromptSegment[]; error: string | null; loading: boolean }>({ text: null, segments: [], error: null, loading: false })
  const historyLen = useTodoHistory((s) => s.byKey[historyKey(nodeId, item.id)]?.events.length ?? 0)
  const previewSeq = useRef(0)
  useEffect(() => {
    if (!open || useFlow || !previewOpen || offline) return
    const seq = ++previewSeq.current
    setPreview((p) => ({ ...p, loading: true, error: null }))
    previewDispatch(nodeId, item.id, noPush).then(
      (r) => seq === previewSeq.current && setPreview({ text: r.text, segments: r.segments, error: null, loading: false }),
      (e) => seq === previewSeq.current && setPreview({ text: null, segments: [], error: describeDispatchError(e, t, false), loading: false }),
    )
    // 这一项的内容（标题、正文、派发次数、activity）和已知的「经过」条数任何一个变了，第一条消息可能就变了
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, useFlow, previewOpen, offline, nodeId, item.id, item.title, item.body, item.updated_ms, item.sessions?.length, item.activity, noPush, historyLen])

  // ---- 会注入的规则（`todo.dispatch_preview` 的 `rules_text`）：项目定了就取，换了项目重新取；纯文字显示 ----
  const rulesSupported = entry?.info?.capabilities.rules === true
  const receivesRules = agent?.capabilities?.system_prompt === true
  // `project`：这份文字是为哪个项目取的。换了项目之后新的没到之前，旧项目的规则文字不显示（它不是这次派发会注入的），也不能发
  const [rules, setRules] = useState<{ text: string | null; error: string | null; loading: boolean; project: string }>({ text: null, error: null, loading: false, project: '' })
  const rulesSeq = useRef(0)
  // 规则在这期间变了（`rule.changed`、本机改的）也要重新取：对话框开着时规则页之外的改动同样算
  const ruleItems = useRules((s) => s.nodes[nodeId]?.items)
  useEffect(() => {
    // 走流程时同样要取：流程的每个 agent 步骤开出的会话也带这些规则，开始之前要能读到
    if (!open || !rulesSupported || offline || project === '') {
      setRules({ text: null, error: null, loading: false, project: '' })
      return
    }
    const seq = ++rulesSeq.current
    setRules((r) => ({ text: r.project === project ? r.text : null, error: null, loading: true, project }))
    previewRules(nodeId, item.id, project).then(
      (text) => seq === rulesSeq.current && setRules({ text, error: null, loading: false, project }),
      (e) => seq === rulesSeq.current && setRules({ text: null, error: describeDispatchError(e, t, false), loading: false, project }),
    )
    // 项目换了、这一项变了、规则变了
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, rulesSupported, offline, nodeId, item.id, item.project, project, ruleItems])
  // 会注入的规则还没取到：先别发（发出去的和对话框里写的不一定是同一份）。取失败了不挡：失败原因就写在那一块里
  const rulesWaiting = !useFlow && rulesSupported && receivesRules && !offline && project !== '' && open && rules.error === null && (rules.text === null || rules.project !== project)
  const block: DispatchBlock | null = baseBlock ?? (rulesWaiting ? 'rulesLoading' : null)

  // ---- 返工 ----
  // 写的话按项记着：关掉、离开页面再回来都还在，开始成功才清
  const [note, setNote] = useRunReworkNote(nodeId, item.id)
  const commit = useDeliveryCommit({ nodeId, detail: rework?.detail, sessionId: rework?.sessionId, open: open && !!rework, online: !offline })
  const phase = rework?.phase
  const sha = commit.commit.state === 'ok' ? commit.commit.sha : undefined
  // 节点说过 `moved`，或读到的提交不是页面上看过的那个：这个对话框里不能再发。发出去之后不再说
  const reviewed = rework?.reviewedSha
  const mismatched = !!sha && !!reviewed && sha !== reviewed
  const stale = phase?.kind === 'moved' || phase?.kind === 'changed' ||
    (phase?.kind === 'editing' && (rework?.changed || mismatched))
  const hold = phase?.kind === 'editing' ? rework?.hold : undefined
  const reworkParams = rework && sha && !stale && !hold && !commit.working && noteSendable(note) && entry?.info?.capabilities.flow_rework === true
    ? { run_id: rework.detail.run.id, sha, note }
    : undefined
  // 请求发出去而结果还没定：只显示发出去的那一份，不给改
  const frozen = phase?.kind === 'unknown' || phase?.kind === 'refused' || (phase?.kind === 'succeeded' && phase.frozen)
  const showDispatchNotes = !stale && !frozen

  // ---- 发送：`message_id` ----
  // 只有「回执丢了」（链路断了 / 超时，不知道这次派发有没有成功）之后的重试才沿用上一次的 id（同一个 id 不会开第二个会话）。
  // 节点回了错误、派发成功、或者这一项在这期间多了会话（说明上一次其实成功了），下一次发送都换新的：
  // 之后同样参数的一次有意的重新派发不能悄悄返回第一次的会话。
  const [error, setError] = useState<string | null>(null)
  const idRef = useRef<{ sig: string; id: string; sessions: number; attempt: Attempt } | null>(null)
  const [pendingNote, setPendingNote] = useState(false)
  const sessionCount = item.sessions?.length ?? 0
  const messageIdFor = (sig: string, attempt: Attempt): string => {
    const prev = idRef.current
    const reuse = prev && prev.sig === sig && prev.sessions === sessionCount
    const id = reuse ? prev.id : uuid()
    idRef.current = { sig, id, sessions: sessionCount, attempt }
    return id
  }

  // 每次打开都从头来：「不 push」重新勾上、旧的错误和预览清掉（上一次关掉时的状态不带进下一次派发）。
  // 唯一的例外：上一次的回执丢了、那次可能已经成功（还留着它的 id）——恢复那次的参数（agent、项目、「不 push」、工作位置）并写明，
  // 这样重试的是同一次尝试；要是这一项在这期间已经多了会话，那次就是成功了，不再沿用
  useEffect(() => {
    if (!open) return
    setError(null)
    setPreviewOpen(false)
    setPreview({ text: null, segments: [], error: null, loading: false })
    const pending = idRef.current
    if (pending && pending.sessions === sessionCount) {
      // 那次是单次会话：带着 `initialFlow` 打开时也回到单次会话，否则看不到提示，还可能再开一个流程运行
      setFlowId('')
      setNoPush(pending.attempt.noPush)
      setAgentId(pending.attempt.agentId)
      setProject(pending.attempt.project)
      setPickedMode(pending.attempt.mode)
      setBaseChoice(pending.attempt.base === null ? null : { project: pending.attempt.project, base: pending.attempt.base })
      setPendingNote(true)
    } else {
      idRef.current = null
      setNoPush(true)
      setPickedMode('worktree')
      setBaseChoice(null)
      setPendingNote(false)
    }
    // 只在打开的那一刻做；之后会话数怎么变都不重置用户正在改的参数
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const send = async (): Promise<void> => {
    if (!agent || !selection || block || busy) return
    setBusy(true)
    setError(null)
    const sentBase = worktreeReady && mode === 'worktree' ? base : null
    const workspace: SessionWorkspace | undefined = worktreeReady ? (mode === 'worktree' ? { mode: 'worktree', ...(sentBase === null ? {} : { base: sentBase }) } : { mode: 'local' }) : undefined
    // 「不 push」只由下面的勾选框决定（daemon 会覆盖同名选项）：不让它混进设置和「上次用的」里
    const options = Object.fromEntries(Object.entries(selection.options).filter(([k]) => k !== 'no_push'))
    const settings = toSessionSettings({ ...selection, options })
    try {
      const res = await dispatchTodo(nodeId, { id: item.id, agent: agent.id, project, ...(workspace ? { workspace } : {}), settings, noPush, messageId: messageIdFor(`${agent.id}\u0000${project}\u0000${noPush}\u0000${worktreeReady ? mode : 'default'}\u0000${sentBase ?? ''}`, { agentId: agent.id, project, noPush, mode, base: sentBase }) })
      idRef.current = null
      setPendingNote(false)
      onOpenChange(false)
      onStarted?.()
      const node = shortNodeId(nodeId, useNodes.getState().order)
      toast.info(t('dispatch.sent', { agent: cleanHintText(agent.label) || agent.id }), { label: t('dispatch.openSession'), run: () => navigateTo(`/n/${node}/s/${res.session.id}`) }, 10_000)
      rememberQuietly(() => setLastUsed(selectionKey(nodeId, agent.id), { model: selection.model, thinking: selection.thinking, mode: selection.mode, options }))
    } catch (e) {
      // 节点明确回了错误（没有开会话）：下一次发送换新的 id；链路断了（不知道成没成）：留着 id，重试安全
      if (e instanceof RpcCallError && e.kind === 'rpc') {
        idRef.current = null
        setPendingNote(false)
      }
      if (e instanceof RpcCallError && e.reason === 'bad_base') reloadBranches()
      setError(describeDispatchError(e, t, worktreeReady && mode === 'worktree'))
    } finally {
      setBusy(false)
    }
  }

  const blockText = block === 'mirrorUnavailable' && agent ? mirrorAgentProblem(t, agent) ?? t('agent.status.disabled') : block === 'offline' ? unreachableText(t, entry?.conn, 'dispatch.blocked.offline') : block === 'noAgent' ? t('dispatch.blocked.noAgent') : block === 'noProject' ? t('dispatch.blocked.noProject') : block === 'gitPending' ? t('dispatch.blocked.gitPending') : block === 'noPushUnsupported' ? t('dispatch.blocked.noPush', { agent: cleanHintText(agent?.label) || agent?.id || '' }) : block === 'rulesLoading' ? t('dispatch.blocked.rulesLoading') : null
  const unreviewed = item.unreviewed && !isHumanSource(item.source)

  const projectField = (
    <>
      <label className="block space-y-1 font-medium">
        {t('todos.project')}
        <Select value={project} disabled={busy} onValueChange={(next) => { setProject(next); setBaseChoice(null) }} data-testid="dispatch-project">
          <SelectOption value="">{item.project ? '—' : t('dispatch.pickProject')}</SelectOption>
          {item.project && !projects.some((p) => p.name === item.project) ? <SelectOption value={item.project}>{cleanOneLine(item.project)}</SelectOption> : null}
          {projects.map((p) => (
            <SelectOption key={p.name} value={p.name}>
              {p.name}
            </SelectOption>
          ))}
        </Select>
      </label>
      {!item.project && project !== '' ? <p className="text-xs text-fg-muted">{t('dispatch.projectWrittenBack')}</p> : null}
    </>
  )

  const dialog = (content: ReactNode) => (
    <Dialog open={open} onOpenChange={(o) => !busy && onOpenChange(o)} title={t(rework ? 'flows.rework.title' : 'dispatch.title')} description={cleanOneLine(item.title, 80)} closeLabel={t('common.close')} testId="dispatch-dialog" size="lg" onCloseAutoFocus={onCloseAutoFocus}>
      <div className="space-y-3 text-sm">
        {unreviewed && showDispatchNotes ? (
          <p className="rounded-md border border-border bg-bg-subtle p-2 text-fg-muted" data-testid="dispatch-accepts-note">
            {t('dispatch.acceptsNote')}
          </p>
        ) : null}

        {(item.unsynced || item.failed) && showDispatchNotes ? (
          // 单次会话和流程都由节点用它存着的文字组装消息
          <p className="flex items-start gap-1.5 rounded-md border border-warning/40 bg-warning-subtle p-2" role="note" data-testid="dispatch-unsaved">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden />
            {t('dispatch.unsaved')}
          </p>
        ) : null}

        {flowSupported && !rework && <FlowPicker ref={flowPicker} node={nodeId} routing={routing} flowId={flowId} change={setFlowId} busy={busy} />}
        {flowSupported && !rework && <RecentFlow node={nodeId} project={project} routing={routing} flowId={flowId} change={chooseRecentFlow} busy={busy} />}

        {content}
      </div>
    </Dialog>
  )

  // 会写进系统提示的规则全文。`forFlow`：走流程时没有选 agent 这一步，规则写进每个 agent 步骤开出的会话
  const rulesField = (forFlow: boolean) =>
    rulesSupported && project !== '' ? (
      <div className="space-y-1" data-testid="dispatch-rules">
        <p className="text-sm font-medium">{t('dispatch.rules.title')}</p>
        {!forFlow && !agent ? null : !forFlow && !receivesRules ? (
          <p className="rounded-md border border-warning/40 bg-warning-subtle p-2 text-fg-muted" role="note" data-testid="dispatch-rules-unsupported">
            {t('dispatch.rules.unsupported', { agent: agent ? cleanHintText(agent.label) || agent.id : '' })}
          </p>
        ) : rules.error ? (
          <p className="text-danger" role="alert" data-testid="dispatch-rules-error">
            {rules.error}
          </p>
        ) : rules.text === null || rules.project !== project ? (
          <p className="text-fg-muted" role="status">
            {t('dispatch.rules.loading')}
          </p>
        ) : rules.text === '' ? (
          <p className="text-fg-muted" data-testid="dispatch-rules-none">
            {t('dispatch.rules.none')}
          </p>
        ) : (
          <>
            <p className="text-xs text-fg-muted" data-testid="dispatch-rules-count">
              {t('dispatch.rules.count', { count: countRules(rules.text) })}
            </p>
            {forFlow ? (
              <p className="text-xs text-fg-muted" data-testid="dispatch-rules-flow-note">
                {t('dispatch.rules.flowNote')}
              </p>
            ) : null}
            <pre className="scroll-thin max-h-48 overflow-auto rounded-md border border-border bg-bg-subtle p-2 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="dispatch-rules-text" aria-busy={rules.loading}>
              {rules.text}
            </pre>
          </>
        )}
      </div>
    ) : null

  if (rework) {
    if (stale) {
      const moved = phase?.kind === 'moved' ? phase : phase?.kind === 'changed' ? phase.moved : undefined
      return dialog(<ReworkChanged
        note={note}
        reviewed={moved?.reviewed ?? reviewed}
        head={moved ? moved.head : mismatched ? sha : undefined}
        refusal={phase?.kind === 'moved' ? 'first' : moved ? 'resend' : undefined}
        request={phase?.kind === 'changed' ? phase.request : undefined}
        onClose={() => onOpenChange(false)}
      />)
    }
    if (frozen) {
      return dialog(<ReworkSent phase={rework.phase} offline={offline ? unreachableText(t, entry?.conn, 'dispatch.blocked.offline') : undefined} unsupported={entry?.info?.capabilities.flow_rework !== true} onResend={rework.resend} onClose={() => onOpenChange(false)} />)
    }
    return dialog(
      <>
        <ReworkFields nodeId={nodeId} detail={rework.detail} delivery={commit} note={note} onNote={setNote} runsLeft={MAX_RUNS_PER_TODO - (item.runs?.length ?? 0)} disabled={busy} onRecheck={() => { commit.reload(); rework.refreshDetail() }} />
        {hold ? (
          <div className="flex flex-wrap items-center gap-2 text-fg-muted" role="status" data-testid="rework-hold">
            <p>{hold}</p>
            {rework.holdAction}
          </div>
        ) : null}
        {flowGone ? <p role="alert" className="text-warning" data-testid="rework-flow-gone">{t('flows.rework.flowGone')}</p> : null}
        <FlowPicker node={nodeId} routing={routing} flowId={flowId} change={setFlowId} busy={busy} emptyLabel={t('flows.rework.pickFlow')} />
        {rulesField(true)}
        {!useFlow || (routing && (!selected || selected.errors?.length)) ? (
          <div className="flex justify-end">
            <Button onClick={() => onOpenChange(false)}>{t('common.cancel')}</Button>
          </div>
        ) : (
          <FlowStartForm
            key={JSON.stringify([nodeId, flowId, selected?.updated_ms])}
            flowId={flowId}
            item={item}
            project={project}
            worktreeReady={flowWorktreeReady}
            busy={busy}
            setBusy={setBusy}
            onClose={() => onOpenChange(false)}
            rework={{ detail: rework.detail, params: reworkParams, submit: rework.submit, errorText: (cause) => reworkError(cause, t) }}
          />
        )}
      </>,
    )
  }

  if (useFlow) {
    return dialog(
      <>
        {projectField}
        {startField}
        {rulesField(true)}
        {routing && !selected ? <p role="alert">{t('flows.notFound')}</p> : routing && selected?.errors?.length ? null :
        <FlowStartForm key={JSON.stringify([nodeId, flowId, selected?.updated_ms])} flowId={flowId} item={item} project={project} worktreeReady={flowWorktreeReady} base={base} onBadBase={reloadBranches} busy={busy} setBusy={setBusy} onClose={() => onOpenChange(false)} onStarted={onStarted} />}
      </>,
    )
  }

  return dialog(
    <>
        {pendingNote ? (
          <p className="rounded-md border border-warning/40 bg-warning-subtle p-2" role="status" data-testid="dispatch-pending-note">
            {t('dispatch.pendingAttempt')}
          </p>
        ) : null}

        {/* 没有一个能用、但列着镜像 agent：没有可选的模型，只列出它们各自为什么用不了 */}
        {!agent && hasMirror ? <AgentPicker agents={choices} value="" onChange={setAgentId} stacked testId="dispatch-agent" disabled={busy} /> : null}
        {agent ? <MirrorAgentLocation agent={agent} /> : null}
        {controlAgent && selection ? (
          <div data-testid="dispatch-settings">
            {dangerousDefault ? <DangerousDefaultHint agent={controlAgent} mode={dangerousDefault} /> : null}
            <SettingsControls agent={controlAgent} agents={{ nodeId, list: choices, onChange: setAgentId }} disabled={busy} value={selection} onChange={setSelection} dangerousForbidden={entry?.dangerousForbidden} customKey={`${nodeId}:${controlAgent.id}`} idPrefix="dispatch" layout="stacked" />
          </div>
        ) : null}

        {projectField}

        {project !== '' && !gitPending ? (
          <fieldset className="space-y-1" data-testid="dispatch-workspace">
            <legend className="font-medium">{t('dispatch.workspace')}</legend>
            {worktreeReady ? (
              <>
                <label className="flex items-center gap-2">
                  <input type="radio" name="dispatch-workspace" checked={mode === 'worktree'} onChange={() => setPickedMode('worktree')} className="accent-[var(--accent)]" data-testid="dispatch-workspace-worktree" />
                  {t('dispatch.workspaceWorktree')}
                </label>
                <label className="flex items-center gap-2">
                  <input type="radio" name="dispatch-workspace" checked={mode === 'local'} onChange={() => setPickedMode('local')} className="accent-[var(--accent)]" data-testid="dispatch-workspace-local" />
                  {t('dispatch.workspaceLocal')}
                </label>
              </>
            ) : null}
            {mode === 'local' ? (
              <p className="flex items-start gap-1.5 rounded-md border border-warning/40 bg-warning-subtle p-2 text-fg" role="note" data-testid="dispatch-no-isolation">
                <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden />
                {worktreeReady ? t('dispatch.noIsolation') : t('dispatch.noIsolationNoWorktree')}
              </p>
            ) : null}
          </fieldset>
        ) : null}

        {startField}

        <div className="space-y-1">
          <label className="flex items-start gap-2 font-medium">
            <input
              type="checkbox"
              checked={noPush}
              onChange={(e) => setNoPush(e.target.checked)}
              className="mt-0.5 accent-[var(--accent)]"
              data-testid="dispatch-no-push"
            />
            {t('dispatch.noPush')}
          </label>
          {noPush && agent && !declared ? (
            <p className="flex items-start gap-1.5 rounded-md border border-warning/40 bg-warning-subtle p-2" role="alert" data-testid="dispatch-no-push-warning">
              <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden />
              {t('dispatch.noPushUnsupported', { agent: cleanHintText(agent.label) || agent.id })}
            </p>
          ) : null}
          {!noPush ? (
            <p className="rounded-md border border-warning/40 bg-warning-subtle p-2" role="note" data-testid="dispatch-push-allowed">
              {t('dispatch.pushAllowed')}
            </p>
          ) : (
            <p className="text-xs text-fg-muted">{t('dispatch.noPushHint')}</p>
          )}
        </div>

        {rulesField(false)}

        <div className="space-y-1">
          <button type="button" aria-expanded={previewOpen} onClick={() => setPreviewOpen((o) => !o)} className="text-sm font-medium text-accent-text hover:underline" data-testid="dispatch-preview-toggle">
            {previewOpen ? t('dispatch.hidePreview') : t('dispatch.showPreview')}
          </button>
          {previewOpen ? (
            <div className="space-y-1" data-testid="dispatch-preview-box">
              <p className="text-xs text-fg-muted">{t('dispatch.previewNote')}</p>
              {preview.loading && preview.text === null ? <p className="text-fg-muted" role="status">{t('dispatch.previewLoading')}</p> : null}
              {preview.error ? (
                <p className="text-danger" role="alert" data-testid="dispatch-preview-error">
                  {preview.error}
                </p>
              ) : null}
              {/* 节点按段给了就分段显示（你写的 / anycon 加的），旧 daemon 只有整段文字 */}
              {preview.text !== null && preview.segments.length > 0 ? (
                <div className="scroll-thin max-h-96 overflow-auto" data-testid="dispatch-preview-segments">
                  <PromptSegments segments={preview.segments} busy={preview.loading} />
                </div>
              ) : preview.text !== null ? (
                <pre className="scroll-thin max-h-64 overflow-auto rounded-md border border-border bg-bg-subtle p-2 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="dispatch-preview" aria-busy={preview.loading}>
                  {preview.text}
                </pre>
              ) : null}
            </div>
          ) : null}
        </div>

        {blockText ? (
          <p className="text-fg-muted" role="status" data-testid="dispatch-blocked" data-reason={block}>
            {blockText}
          </p>
        ) : null}
        {error ? (
          <p className="text-danger" role="alert" data-testid="dispatch-error">
            {error}
          </p>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button onClick={() => onOpenChange(false)} disabled={busy} data-testid="dispatch-cancel">
            {t('common.cancel')}
          </Button>
          <Button variant="primary" disabled={busy || block !== null || !selection} onClick={() => void send()} data-testid="dispatch-send">
            {busy ? t('dispatch.sending') : t('dispatch.send')}
          </Button>
        </div>
    </>,
  )
}
