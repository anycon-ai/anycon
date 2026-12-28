import { useId, useMemo, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { Bot, Pencil } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { TodoFlowRuns } from '@/features/flows/TodoFlowRuns'
import { Markdown } from '@/components/Markdown'
import { formatDateTime } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { navigateTo } from '@/lib/navigate'
import { useSessions } from '@/stores/sessions'
import { Button } from '@/ui/Button'
import { Input, Textarea } from '@/ui/Field'
import { RpcCallError } from '@/transport/rpcClient'
import { Dialog } from '@/ui/Overlay'
import { Chip } from '@/ui/Misc'
import { ClampedBlock } from '@/ui/ClampedBlock'
import { deleteConfirmed, retryTodoOp, setTodoState } from '../actions'
import { activeRunId, useHasActiveRun } from '../runStop'
import { changedElsewhere, dirtyFields, draftKey, useDrafts, type EditField, type EditValues } from '../drafts'
import { discardOp, updateTodo, type EditableFields } from '../service'
import { describeRepeatNowError, runRepeatNow, useOpenCopy } from '../repeatNow'
import { useTodos } from '../store'
import { isAgentSource, isHumanSource, isOtherSource } from '../source'
import { isClosed, UI_STATES, type ViewTodo } from '../types'
import { cleanHintText } from '@/lib/hint'
import { unreachableText } from '@/lib/unreachable'
import { bodyError, cleanOneLine, TWIN_BODY_BYTES, utf8Bytes, type FieldError } from '../validate'
import { dueFromInput } from './CaptureForm'
import { activityOf, isReview } from '../activity'
import { DispatchDialog } from './DispatchDialog'
import { HandlerChip, LinkedStatus } from './ActivityBits'
import { MoveTodoDialog } from './MoveTodoDialog'
import { AutoCloseField, RepeatField, RepeatFromChip, RepeatTemplateChip, repeatInputText, repeatSummary, useNodeSupportsInterval, useNodeSupportsRepeat } from './RepeatBits'
import { formOf, repeatFromInput, repeatInputProblem, repeatToInput } from '../repeat'
import { appendToNotes, useNodeSupportsState } from '../state'
import { KeepStateField, RepeatPreview, StateExamples, StatePanel, type PreviewBase } from './StateBits'
import { TwinEachCopyRow, TwinHandlerButton } from '@/features/twin/TodoParts'
import { TodoHistory } from './TodoHistory'
import { fieldErrorText, outboxErrorText } from './errors'
import { Select, SelectOption } from '@/ui/Select'

/** 毫秒 → `datetime-local` 的值（本地时间，到分钟）。 */
export function dueToInput(ms: number | null | undefined): string {
  if (ms == null) return ''
  const d = new Date(ms)
  const p = (n: number): string => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`
}

/**
 * 单项详情（桌面在右半边，手机是二级页，spec/web.md § 4.12）：标题和正文可编辑（不编辑时正文按 Markdown 渲染，和助手消息同一条
 * 消毒管线，从不当 HTML）、项目、期望时间、状态（打开 / 处理中 / 完成 / 不做了）、删除（二次确认）；agent 记的项有回到来源会话的链接。
 */
/** 草稿里的字段值（和 `datetime-local` 的格式）：从一项现在的样子读出来。 */
export function valuesOf(item: Pick<ViewTodo, 'title' | 'body' | 'project' | 'due_ms' | 'repeat'>): EditValues {
  return { title: item.title, body: item.body, project: item.project ?? '', due: dueToInput(item.due_ms), repeat: repeatToInput(item.repeat) }
}

export function TodoDetail({ item, online, onDeleted }: { item: ViewTodo; online: boolean; onDeleted?: () => void }) {
  const { t, i18n } = useTranslation()
  const nodeName = useNodes((s) => cleanHintText(s.byId[item.node_id]?.name) || item.node_id.slice(0, 8))
  const order = useNodes((s) => s.order)
  const sessionKnown = useSessions((s) => (item.source.session_id ? !!s.list[item.source.session_id] : false))
  const outbox = useTodos((s) => s.outbox)
  const failedOps = useMemo(() => outbox.filter((r) => r.node_id === item.node_id && r.id === item.id && r.state === 'failed'), [outbox, item.node_id, item.id])
  const key = draftKey(item.node_id, item.id)
  const draft = useDrafts((s) => s.drafts[key])
  const editing = draft !== undefined
  const [error, setError] = useState<FieldError | null>(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [confirmDiscard, setConfirmDiscard] = useState(false)
  const [saving, setSaving] = useState(false)
  const [moving, setMoving] = useState(false)
  const [dispatching, setDispatching] = useState(false)
  const bodyHintId = useId()
  // 节点不在线时禁用的按钮：原因写成看得见的一行字，按钮用 aria-describedby 指向它（`title` 只有鼠标悬停才看得到）
  const offlineId = useId()
  const conn = useNodes((s) => s.byId[item.node_id]?.conn)
  const offlineDesc = online ? undefined : offlineId
  const runNowBlockedId = useId()
  const [runningNow, setRunningNow] = useState(false)
  const [runNowError, setRunNowError] = useState<{ message: string; copyId?: string } | null>(null)
  const activity = activityOf(item)
  // 有别的支持清单的节点才有「移到另一个节点…」
  // 周期项（模板）不能移：移过去的只是一份普通的项，规则会丢
  const otherNodeSupportsTodo = useNodes((s) => s.order.some((id) => id !== item.node_id && s.byId[id]?.info?.capabilities.todo === true))
  const canMove = !item.repeat && otherNodeSupportsTodo
  const { title, body, project, due_ms, repeat } = item
  const repeatInput = repeatToInput(repeat)
  const current = useMemo(() => valuesOf({ title, body, project, due_ms, repeat }), [title, body, project, due_ms, repeat])
  const repeatSupported = useNodeSupportsRepeat(item.node_id)
  const intervalSupported = useNodeSupportsInterval(item.node_id)
  const openCopy = useOpenCopy(item.node_id, item.id)
  const stateSupported = useNodeSupportsState(item.node_id)
  const hasRun = useHasActiveRun(item)

  // 交给 Twin 的项：备注比分拣读的长度长时说一声（不拦保存，派出去的 agent 拿到的是全文）
  const draftBodyBytes = draft && item.handler === 'twin' ? utf8Bytes(draft.values.body) : 0
  const twinReadsPart = draftBodyBytes > TWIN_BODY_BYTES
  const dirty = draft ? dirtyFields(draft) : []
  const repeatProblem = repeatInputProblem(draft?.values.repeat ?? '')
  // 编辑期间别处改了的字段：没改过的字段不会被发出去（保存只发用户改过的），在这里告诉用户；两边都改了的字段让用户选
  const elsewhere = draft ? changedElsewhere(draft, current) : []
  const conflicts = elsewhere.filter((f) => dirty.includes(f))
  const quiet = elsewhere.filter((f) => !dirty.includes(f))
  const fieldName = (f: EditField): string => t(f === 'title' ? 'todos.fieldTitle' : f === 'body' ? 'todos.fieldBody' : f === 'project' ? 'todos.project' : f === 'repeat' ? 'todos.repeat.label' : 'todos.due')

  const setField = (f: EditField, v: string): void => useDrafts.getState().set(key, f, v)
  // 「复制到备注」「插入示例」：追加到备注末尾，前面空一行；超过上限就不追加，按备注的校验提示
  const appendToBody = (text: string): FieldError | null => {
    const next = appendToNotes(draft?.values.body ?? '', text)
    const e = bodyError(next)
    if (e) return e
    setField('body', next)
    return null
  }
  // 预览用表单里此刻的内容；标题清空了就用存着的（预览要一个合格的标题）
  const draftTitle = draft?.values.title ?? ''
  const previewBase: PreviewBase = { id: item.id, ...(draftTitle.trim() ? { title: draftTitle } : {}), body: draft?.values.body ?? item.body, project: draft?.values.project ?? item.project ?? '' }
  const draftForm = formOf(draft?.values.repeat ?? '')

  const save = async (): Promise<void> => {
    if (!draft || saving || conflicts.length > 0) return
    // 只发用户改过的字段（草稿对开始编辑时那一项的差）；期望时间只有改了输入才发（输入只到分钟，没碰就不能把秒和毫秒抹掉）
    const fields: EditableFields = {}
    if (dirty.includes('title')) fields.title = draft.values.title
    if (dirty.includes('body')) fields.body = draft.values.body
    if (dirty.includes('project')) {
      const p = draft.values.project.trim()
      if (p) fields.project = p
      else fields.clear = ['project']
    }
    if (dirty.includes('due')) {
      const d = dueFromInput(draft.values.due)
      if (d != null) fields.due_ms = d
      else fields.clear = [...(fields.clear ?? []), 'due_ms']
    }
    if (dirty.includes('repeat')) {
      const r = repeatFromInput(draft.values.repeat ?? '')
      if (r) fields.repeat = r
      else fields.clear = [...(fields.clear ?? []), 'repeat']
    }
    if (Object.keys(fields).length > 0) {
      setSaving(true)
      const r = await updateTodo(item.node_id, item.id, fields)
      setSaving(false)
      if (!r.ok) {
        setError(r.error)
        return
      }
    }
    setError(null)
    useDrafts.getState().clear(key)
  }

  const runNow = async (): Promise<void> => {
    if (runningNow) return
    setRunningNow(true)
    setRunNowError(null)
    try {
      const copy = await runRepeatNow(item.node_id, item.id)
      const node = shortNodeId(item.node_id, useNodes.getState().order)
      toast.info(t('todos.repeat.runNow.done'), { label: t('todos.repeat.runNow.open'), run: () => navigateTo(`/todos/${node}/${copy.id}`) }, 10_000)
    } catch (e) {
      setRunNowError({ message: describeRepeatNowError(e, t), ...(e instanceof RpcCallError && e.todoId ? { copyId: e.todoId } : {}) })
    } finally {
      setRunningNow(false)
    }
  }

  const cancel = (): void => {
    if (dirty.length > 0) setConfirmDiscard(true)
    else useDrafts.getState().clear(key)
  }

  // 单击「收下」的 agent 项：没有编辑控件，只有收下 / 丢掉（spec/web.md § 4.11、§ 4.12）
  // 只有 agent 项、或自己带着 `unreviewed` 的不认识的来源，才走「收下 / 丢掉」；人记的 `unreviewed` 恒为 false
  const pendingReview = item.unreviewed && !isHumanSource(item.source)
  // 动作行里因为离线而禁用的按钮（周期项的「现在执行一次」、普通项的「让 agent 处理」）的原因
  const offlineText = online || isClosed(item.state) ? null : item.repeat ? (intervalSupported ? unreachableText(t, conn, 'todos.repeat.runNow.offline') : null) : unreachableText(t, conn, 'dispatch.blocked.offline')

  const states = item.state === 'waiting' || item.state === 'review' ? [...UI_STATES, item.state] : UI_STATES
  return (
    <div className="space-y-4" data-testid="todo-detail" data-id={item.id}>
      <div className="flex flex-wrap items-center gap-2">
        {isAgentSource(item.source) ? (
          <Chip tone="info" icon={<Bot className="size-3" aria-hidden />}>
            {t('todos.byAgent')}
          </Chip>
        ) : isOtherSource(item.source) ? (
          <Chip tone="info" icon={<Bot className="size-3" aria-hidden />} testId="todo-auto">
            {t('todos.byOther')}
          </Chip>
        ) : null}
        {activity ? (
          <Chip tone={activity === 'review' ? 'success' : activity === 'waiting' ? 'warning' : 'info'} testId="todo-activity" dataState={activity}>
            {t(`todos.activity.${activity}`)}
          </Chip>
        ) : null}
        <LinkedStatus item={item} />
        <HandlerChip item={item} />
        <RepeatTemplateChip item={item} />
        <RepeatFromChip item={item} />
        {item.failed ? <Chip tone="danger">{t('todos.notSaved')}</Chip> : item.unsynced ? <Chip tone="warning">{t('todos.notSynced')}</Chip> : null}
        <span className="text-xs text-fg-subtle">{nodeName}</span>
      </div>

      {editing ? (
        <form
          className="space-y-3"
          onSubmit={(e) => {
            e.preventDefault()
            void save()
          }}
        >
          <label className="block space-y-1 text-sm font-medium">
            {t('todos.fieldTitle')}
            <Input value={draft?.values.title ?? ''} onChange={(e) => setField('title', e.target.value)} data-testid="todo-edit-title" />
          </label>
          <label className="block space-y-1 text-sm font-medium">
            {t('todos.fieldBody')}
            <Textarea rows={8} value={draft?.values.body ?? ''} onChange={(e) => setField('body', e.target.value)} aria-describedby={bodyHintId} data-testid="todo-edit-body" />
            {/* 派发时标题和备注就是给 agent 的第一条消息（daemon 的 `compose_first_message`），Twin 判断时也读这两项 */}
            <span id={bodyHintId} className="block text-xs font-normal text-fg-subtle" data-testid="todo-edit-body-hint">
              {t('todos.bodyHint')}
            </span>
            {twinReadsPart ? (
              <span className="block text-xs font-normal text-warning" role="status" data-testid="todo-edit-body-twin-limit">
                {t('todos.bodyTwinLimit', { bytes: draftBodyBytes, limit: TWIN_BODY_BYTES })}
              </span>
            ) : null}
          </label>
          {stateSupported && draftForm.choice !== 'none' && draftForm.keepState ? <StateExamples onAppend={appendToBody} testId="todo-edit-state-examples" /> : null}
          <div className="flex flex-wrap gap-3">
            <label className="flex flex-col gap-1 text-sm font-medium">
              {t('todos.project')}
              <Input value={draft?.values.project ?? ''} onChange={(e) => setField('project', e.target.value)} className="w-44" data-testid="todo-edit-project" />
            </label>
            <label className="flex flex-col gap-1 text-sm font-medium">
              {t('todos.due')}
              <Input type="datetime-local" value={draft?.values.due ?? ''} onChange={(e) => setField('due', e.target.value)} className="w-auto" data-testid="todo-edit-due" />
            </label>
          </div>
          {repeatSupported || repeatInput ? (
            <div className="space-y-1 text-sm font-medium">
              <span>{t('todos.repeat.label')}</span>
              <RepeatField value={draft?.values.repeat ?? ''} onChange={(v) => setField('repeat', v)} intervalSupported={intervalSupported} testId="todo-edit-repeat" />
              {intervalSupported ? <AutoCloseField value={draft?.values.repeat ?? ''} onChange={(v) => setField('repeat', v)} testId="todo-edit-repeat" /> : null}
              <KeepStateField nodeId={item.node_id} value={draft?.values.repeat ?? ''} onChange={(v) => setField('repeat', v)} base={previewBase} onAppend={appendToBody} testId="todo-edit-repeat" />
              {repeatProblem ? <p className="text-xs font-normal text-danger" data-testid="todo-edit-repeat-error">{t(repeatProblem === 'at' ? 'todos.errors.repeat.invalid' : repeatProblem === 'until' ? 'todos.errors.repeat.until' : 'todos.errors.repeat.every')}</p> : null}
            </div>
          ) : null}
          {draftForm.choice !== 'none' ? <RepeatPreview nodeId={item.node_id} base={previewBase} repeat={draft?.values.repeat ?? ''} testId="todo-edit-repeat-preview" /> : null}
          {quiet.length > 0 ? (
            <div className="space-y-1 rounded-md border border-warning/40 bg-warning-subtle p-3 text-sm" role="status" data-testid="todo-changed-elsewhere">
              <p>{t('todos.editedElsewhere', { fields: quiet.map(fieldName).join(', ') })}</p>
              <Button size="sm" onClick={() => draft && useDrafts.getState().rebase(key, quiet, current, true)} data-testid="todo-show-theirs">
                {t('todos.showTheirs')}
              </Button>
            </div>
          ) : null}
          {conflicts.map((f) => (
            <div key={f} className="space-y-2 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm" role="alert" data-testid="todo-conflict" data-field={f}>
              <p className="font-medium">{t('todos.conflict', { field: fieldName(f) })}</p>
              <p className="text-fg-muted">
                {t('todos.theirs')}: <span className="whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="todo-conflict-theirs">{f === 'repeat' ? repeatInputText(t, current.repeat ?? '') : current[f] || t('todos.none')}</span>
              </p>
              <div className="flex gap-2">
                <Button size="sm" onClick={() => useDrafts.getState().rebase(key, [f], current, false)} data-testid="todo-keep-mine">
                  {t('todos.keepMine')}
                </Button>
                <Button size="sm" onClick={() => useDrafts.getState().rebase(key, [f], current, true)} data-testid="todo-use-theirs">
                  {t('todos.useTheirs')}
                </Button>
              </div>
            </div>
          ))}
          {error ? (
            <p role="alert" className="text-sm text-danger" data-testid="todo-edit-error">
              {fieldErrorText(t, error)}
            </p>
          ) : null}
          <div className="flex gap-2">
            <Button type="submit" variant="primary" disabled={saving || conflicts.length > 0} data-testid="todo-save">
              {t('common.save')}
            </Button>
            <Button
              onClick={() => {
                setError(null)
                cancel()
              }}
              data-testid="todo-cancel-edit"
            >
              {t('common.cancel')}
            </Button>
          </div>
        </form>
      ) : (
        <>
          <div className="flex items-start gap-2">
            <h2 className="min-w-0 flex-1 text-lg font-semibold [overflow-wrap:anywhere]" data-testid="todo-title">
              {cleanOneLine(item.title)}
            </h2>
            {pendingReview ? null : (
              <Button size="sm" onClick={() => useDrafts.getState().start(key, current)} icon={<Pencil className="size-3.5" aria-hidden />} data-testid="todo-edit">
                {t('todos.edit')}
              </Button>
            )}
          </div>
          {item.body ? (
            <div className="rounded-md border border-border">
              <ClampedBlock contentClassName="p-3" testId="todo-body">
                <Markdown text={item.body} />
              </ClampedBlock>
            </div>
          ) : (
            <p className="text-sm text-fg-subtle">{t('todos.noBody')}</p>
          )}
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
            <dt className="text-fg-subtle">{t('todos.project')}</dt>
            <dd>{item.project ? cleanOneLine(item.project) : t('todos.none')}</dd>
            <dt className="text-fg-subtle">{t('todos.due')}</dt>
            <dd>{item.due_ms ? formatDateTime(item.due_ms, i18n.language) : t('todos.none')}</dd>
            {item.repeat ? (
              <>
                <dt className="text-fg-subtle">{t('todos.repeat.label')}</dt>
                <dd data-testid="todo-repeat-rule">{isClosed(item.state) ? repeatSummary(t, i18n.language, { ...item.repeat, next_ms: null }) : repeatSummary(t, i18n.language, item.repeat)}</dd>
                {item.repeat.auto_close ? (
                  <>
                    <dt className="text-fg-subtle">{t('todos.repeat.autoClose.short')}</dt>
                    <dd data-testid="todo-repeat-auto-close">{t('todos.repeat.autoClose.on')}</dd>
                  </>
                ) : null}
                {item.repeat.keep_state ? (
                  <>
                    <dt className="text-fg-subtle">{t('todos.runState.keep.short')}</dt>
                    <dd data-testid="todo-repeat-keep-state">{t(item.repeat.state_hint_off ? 'todos.runState.keep.onNoNote' : 'todos.runState.keep.on')}</dd>
                  </>
                ) : null}
                <TwinEachCopyRow item={item} />
              </>
            ) : null}
          </dl>
          {item.repeat ? <RepeatPreview nodeId={item.node_id} base={{ id: item.id }} repeat={repeatInput} /> : null}
          <StatePanel item={item} />
        </>
      )}

      {/* 动作这一行和上面的内容（编辑时是「保存 / 取消」）之间画一条线，免得看成同一组按钮 */}
      {pendingReview ? (
        <div className="flex flex-wrap items-center gap-2 border-t border-border pt-4" data-testid="todo-review">
          <p className="w-full text-sm text-fg-muted">{t(isAgentSource(item.source) ? 'inbox.laterBody' : 'inbox.laterBodyOther')}</p>
          <Button variant="primary" disabled={!online} aria-describedby={offlineDesc} onClick={() => void updateTodo(item.node_id, item.id, { reviewed: true })} data-testid="todo-accept">
            {t('inbox.accept')}
          </Button>
          <Button disabled={!online} aria-describedby={offlineDesc} onClick={() => void setTodoState(item, 'dropped', { quiet: true })} data-testid="todo-dismiss">
            {t('inbox.dismiss')}
          </Button>
          <Button disabled={!online} aria-describedby={offlineDesc} onClick={() => setDispatching(true)} data-testid="todo-dispatch">
            {t('dispatch.action')}
          </Button>
          {online ? null : (
            <p id={offlineId} className="w-full text-sm text-fg-muted" data-testid="todo-offline-note">
              {unreachableText(t, conn, 'inbox.acceptOffline')}
            </p>
          )}
        </div>
      ) : (
      <div className="flex flex-wrap items-center gap-3 border-t border-border pt-4" data-testid="todo-actions">
        {item.repeat ? (
          // 周期项是模板，不是要做的事：没有「状态」下拉（它只有在重复 / 停了两种），每个按钮的名字直接说它对模板做什么，
          // 上面一句话说清这几个按钮的后果（复制出来的项不受影响）
          <>
            <p className="w-full text-sm text-fg-muted" data-testid="todo-repeat-note">
              {t(isClosed(item.state) ? 'todos.repeat.noteClosed' : intervalSupported ? 'todos.repeat.noteRunNow' : 'todos.repeat.note')}
            </p>
            {!isClosed(item.state) && intervalSupported ? (
              <Button disabled={!online || runningNow || !!openCopy} onClick={() => void runNow()} aria-describedby={[offlineDesc, openCopy ? runNowBlockedId : undefined].filter(Boolean).join(' ') || undefined} data-testid="todo-run-now">
                {t('todos.repeat.runNow.action')}
              </Button>
            ) : null}
            {isClosed(item.state) ? (
              <Button onClick={() => void setTodoState(item, 'open')} data-testid="todo-reopen">
                {t('todos.repeat.resume')}
              </Button>
            ) : (
              <Button onClick={() => void setTodoState(item, 'done')} data-testid="todo-done">
                {t('todos.repeat.stop')}
              </Button>
            )}
          </>
        ) : (
          <>
            <label className="flex items-center gap-2 text-sm font-medium whitespace-nowrap">
              {t('todos.state')}
              <Select value={item.state} onValueChange={(next) => void setTodoState(item, next as ViewTodo['state'], { undo: false })} className="w-auto" data-testid="todo-state">
                {states.map((s) => (
                  <SelectOption key={s} value={s}>
                    {t(`todos.states.${s}`)}
                  </SelectOption>
                ))}
              </Select>
            </label>
            {isClosed(item.state) ? (
              <Button onClick={() => void setTodoState(item, 'open')} data-testid="todo-reopen">
                {t('todos.reopen')}
              </Button>
            ) : (
              <>
                {/* 一行一个主按钮：待验收的项是「完成」，其余是「让 agent 处理」 */}
                <Button variant={isReview(item) ? 'primary' : 'outline'} onClick={() => void setTodoState(item, 'done')} data-testid="todo-done">
                  {t('todos.done')}
                </Button>
                <TwinHandlerButton item={item} />
                <Button variant={isReview(item) ? 'outline' : 'primary'} disabled={!online} aria-describedby={offlineDesc} onClick={() => setDispatching(true)} data-testid="todo-dispatch">
                  {t('dispatch.action')}
                </Button>
              </>
            )}
          </>
        )}
        {isReview(item) ? (
          <Link to="/todos/$node/$todo/review" params={{ node: shortNodeId(item.node_id, order), todo: item.id }} className="inline-flex min-h-control items-center rounded-md border border-border-strong px-3 text-sm font-medium hover:bg-bg-hover max-md:min-h-11" data-testid="todo-review-link">
            {t('todos.reviewPage.open')}
          </Link>
        ) : null}
        {canMove ? (
          <Button onClick={() => setMoving(true)} data-testid="todo-move">
            {t('spaces.move.title')}
          </Button>
        ) : null}
        {/* 删除靠这一行的末尾、不抢主按钮：文字是危险色，点了还有确认框 */}
        <Button variant="ghost" onClick={() => setConfirmDelete(true)} className="ml-auto text-danger hover:text-danger active:text-danger" data-testid="todo-delete">
          {t(item.repeat ? 'todos.repeat.delete' : 'todos.delete')}
        </Button>
        {offlineText ? (
          <p id={offlineId} className="w-full text-sm text-fg-muted" data-testid="todo-offline-note">
            {offlineText}
          </p>
        ) : null}
      </div>
      )}

      {item.repeat && intervalSupported && !isClosed(item.state) && !pendingReview ? (
        openCopy ? (
          <p id={runNowBlockedId} className="text-sm text-fg-muted" data-testid="todo-run-now-blocked">
            {t('todos.repeat.runNow.blocked')}{' '}
            <Link to="/todos/$node/$todo" params={{ node: shortNodeId(item.node_id, order), todo: openCopy.id }} className="font-medium text-accent-text hover:underline" data-testid="todo-run-now-open-copy">
              {t('todos.repeat.runNow.openPrevious')}
            </Link>
          </p>
        ) : runNowError ? (
          <p className="text-sm text-danger" role="alert" data-testid="todo-run-now-error">
            {runNowError.message}{' '}
            {runNowError.copyId ? (
              <Link to="/todos/$node/$todo" params={{ node: shortNodeId(item.node_id, order), todo: runNowError.copyId }} className="font-medium text-accent-text hover:underline">
                {t('todos.repeat.runNow.openPrevious')}
              </Link>
            ) : null}
          </p>
        ) : null
      ) : null}

      {isAgentSource(item.source) ? (
        <p className="text-sm text-fg-muted" data-testid="todo-source">
          {item.source.session_id ? (
            sessionKnown ? (
              <Link to="/n/$node/s/$session" params={{ node: shortNodeId(item.node_id, order), session: item.source.session_id }} className="font-medium text-accent-text hover:underline">
                {t('todos.fromSession')}
              </Link>
            ) : (
              t('todos.sessionGone')
            )
          ) : (
            t('todos.byAgentNoSession')
          )}
        </p>
      ) : null}

      {failedOps.map((r) => (
        <div key={r.seq} className="space-y-2 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm" role="alert" data-testid="todo-failed-op">
          <p>{r.error ? outboxErrorText(t, r.error) : t('todos.errors.rejected')}</p>
          <div className="flex gap-2">
            <Button size="sm" onClick={() => void retryTodoOp(item, r)} data-testid="todo-retry">
              {t('todos.retry')}
            </Button>
            <Button size="sm" variant="outline-danger" onClick={() => void discardOp(r)} data-testid="todo-discard">
              {t('todos.discard')}
            </Button>
          </div>
        </div>
      ))}

      <TodoFlowRuns item={item} />
      <TodoHistory item={item} />

      <DispatchDialog item={item} open={dispatching} onOpenChange={setDispatching} />
      <MoveTodoDialog item={item} open={moving} onOpenChange={setMoving} />

      <Dialog open={confirmDiscard} onOpenChange={setConfirmDiscard} title={t('todos.discardEditTitle')} description={t('todos.discardEditBody')} closeLabel={t('common.close')} testId="todo-discard-edit-dialog">
        <div className="flex justify-end gap-2">
          <Button onClick={() => setConfirmDiscard(false)}>{t('todos.keepEditing')}</Button>
          <Button
            variant="danger"
            onClick={() => {
              setConfirmDiscard(false)
              useDrafts.getState().clear(key)
            }}
            data-testid="todo-discard-edit-confirm"
          >
            {t('todos.discardEdit')}
          </Button>
        </div>
      </Dialog>

      <Dialog
        open={confirmDelete}
        onOpenChange={setConfirmDelete}
        title={t(item.repeat ? 'todos.repeat.deleteTitle' : 'todos.deleteTitle')}
        description={[t(item.repeat ? 'todos.repeat.deleteBody' : 'todos.deleteBody', { title: cleanOneLine(item.title, 80) }), hasRun ? t('todos.runStop.deleteNote') : ''].filter(Boolean).join(' ')}
        closeLabel={t('common.close')}
        testId="todo-delete-dialog"
      >
        <div className="flex justify-end gap-2">
          <Button onClick={() => setConfirmDelete(false)}>{t('common.cancel')}</Button>
          <Button
            variant="danger"
            onClick={() => {
              setConfirmDelete(false)
              // 框里写明了删除会取消运行时，这次确认就是同意取消那一次
              void deleteConfirmed(item, hasRun ? activeRunId(item) : undefined, { clearDraft: true, ...(onDeleted ? { onQueued: onDeleted } : {}) })
            }}
            data-testid="todo-delete-confirm"
          >
            {t(item.repeat ? 'todos.repeat.delete' : 'todos.delete')}
          </Button>
        </div>
      </Dialog>
    </div>
  )
}
