import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { Send } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { supportsFieldSizing } from '@/lib/fieldSizing'
import { cleanHintText } from '@/lib/hint'
import { isImeKey } from '@/lib/ime'
import { useNodeFilter } from '@/lib/nodeFilter'
import { spaceLabelOf } from '@/lib/spaces'
import { pickDefaultNode, rememberTodoNode } from '../defaultNode'
import { useIsTouch } from '@/lib/useMediaQuery'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Input, Textarea } from '@/ui/Field'
import { useCapture } from '../capture'
import { deleteAddedTodo } from '../actions'
import { addTodo } from '../service'
import { useSupportingNodes } from '../store'
import { bodyError, newTodoId, parseCapture, type FieldError } from '../validate'
import { fieldErrorText } from './errors'
import { AutoCloseField, RepeatField, useNodeSupportsInterval, useNodeSupportsRepeat } from './RepeatBits'
import { formOf, repeatFromInput } from '../repeat'
import { appendToNotes, useNodeSupportsState } from '../state'
import { KeepStateField, StateExamples } from './StateBits'
import { Select, SelectGroup, SelectOption } from '@/ui/Select'

/** 本地时间的 `datetime-local` 值 → 毫秒；空 / 不合法 → undefined。 */
export function dueFromInput(v: string): number | undefined {
  if (!v) return undefined
  const ms = new Date(v).getTime()
  return Number.isFinite(ms) ? ms : undefined
}

/**
 * 记一项的输入条（spec/web.md § 4.12.1）：一个输入框，第一行是标题、换行之后是正文；上面一排可选的小项（节点、项目、期望时间）都有缺省值。
 * 发送之后输入框清空、条留着，可以接着记；提示里有「撤销」（撤销 = 删掉刚记的那一项，离线时也照常，走待发队列）。
 * 节点离线照常能记。多个节点支持清单时写明会记到哪个节点。
 */
export function CaptureForm({ autoFocus = true, onEscape, compact }: { autoFocus?: boolean; onEscape?: () => void; compact?: boolean }) {
  const { t } = useTranslation()
  const text = useCapture((s) => s.text)
  const setText = useCapture((s) => s.setText)
  const focusTick = useCapture((s) => s.focusTick)
  const { selected, space, spaces } = useNodeFilter()
  const supporting = useSupportingNodes(selected)
  const lastNode = usePrefs((s) => s.lastTodoNode)
  const lastBySpace = usePrefs((s) => s.lastTodoNodeBySpace)
  const nodes = useNodes((s) => s.byId)
  const touch = useIsTouch()
  const nodeLabel = (id: string): string => cleanHintText(nodes[id]?.name) || id.slice(0, 8)
  const area = useRef<HTMLTextAreaElement>(null)
  // 完整的表单在支持 `field-sizing: content` 的浏览器里按内容增高交给 CSS；空着时仍是一行（不按占位文字折出来的行数撑高）
  const autoSize = !compact && supportsFieldSizing()
  const [pickedNode, setPickedNode] = useState<string | null>(null)
  const [handler, setHandler] = useState<'me' | 'twin'>(() => { try { return localStorage.getItem('anycon.todoHandler') === 'twin' ? 'twin' : 'me' } catch { return 'me' } })
  const [project, setProject] = useState('')
  const [due, setDue] = useState('')
  // 周期规则（`repeatToInput` 的写法，空串 = 不重复）
  const [repeat, setRepeat] = useState('')
  // 这一项保存时用的 id：先定下来，周期项的用法说明（`todo.repeat_preview`）里用的就是它；记成功之后换一个新的
  const [pendingId, setPendingId] = useState(newTodoId)
  const [error, setError] = useState<FieldError | null>(null)
  // 发送进行中：期间不能再发（连按两次回车不会记两项）、输入框只读（等待期间敲的字不会被清掉）
  const [busy, setBusy] = useState(false)
  const sending = useRef(false)
  const errorId = useId()
  const ids = useId()

  // 缺省节点：选中的、支持清单的节点里上次用过的，没有就第一个
  const nodeId = (pickedNode && supporting.includes(pickedNode) ? pickedNode : null) ?? pickDefaultNode(supporting, space, lastNode, lastBySpace)
  const repeatSupported = useNodeSupportsRepeat(nodeId)
  const intervalSupported = useNodeSupportsInterval(nodeId)
  const stateSupported = useNodeSupportsState(nodeId)
  const projects = useMemo(() => (nodeId ? (nodes[nodeId]?.projects ?? []).map((p) => p.name) : []), [nodes, nodeId])

  useEffect(() => {
    if (autoFocus) area.current?.focus()
  }, [autoFocus, focusTick])

  const send = async (): Promise<void> => {
    if (!nodeId || sending.current || text.trim() === '') return
    sending.current = true
    setBusy(true)
    const draft = { text, project, due, repeat, id: pendingId }
    const { title, body } = parseCapture(text)
    // 先清空再等：写进队列之后用户立刻可以接着记下一项；没写成功就把原样放回去（连同错误提示），什么都不丢
    setText('')
    setProject('')
    setDue('')
    setRepeat('')
    let r: Awaited<ReturnType<typeof addTodo>>
    try {
      r = await addTodo(nodeId, { id: draft.id, title, body, ...(nodes[nodeId]?.info?.capabilities.twin ? { handler } : {}), project: draft.project.trim() || null, due_ms: dueFromInput(draft.due) ?? null, ...(repeatSupported ? { repeat: repeatFromInput(draft.repeat) } : {}) })
    } catch (e) {
      console.warn('anycon: adding a to-do failed unexpectedly', e)
      r = { ok: false, error: { field: 'storage', reason: 'failed' } }
    } finally {
      sending.current = false
      setBusy(false)
    }
    if (!r.ok) {
      setText(draft.text)
      setProject(draft.project)
      setDue(draft.due)
      setRepeat(draft.repeat)
      setError(r.error)
      return
    }
    setError(null)
    setPendingId(newTodoId())
    rememberTodoNode(nodeId)
    toast.info(t('todos.added', { title: title.length > 60 ? `${[...title].slice(0, 60).join('')}…` : title }), { label: t('todos.undo'), run: () => void deleteAddedTodo(nodeId, r.id) })
    area.current?.focus()
  }

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (e.key === 'Escape' && onEscape) {
      // 输入法选词时的 Esc 是取消组合，不关输入条。两种都 preventDefault：CaptureHost 在 window 上的 Esc 看到它就不再关
      e.preventDefault()
      if (!isImeKey(e)) onEscape()
    } else if (e.key === 'Enter' && !e.shiftKey && !touch && !isImeKey(e)) {
      e.preventDefault()
      void send()
    }
  }

  if (supporting.length === 0) {
    return (
      <p className="text-sm text-fg-muted" role="status" data-testid="capture-unsupported">
        {t('todos.noSupport')}
      </p>
    )
  }

  const canSend = text.trim() !== '' && !busy
  // 「复制到备注」「插入示例」：追加到正文末尾（第一行是标题）；还没有标题时空出第一行给标题。超过上限不追加，按正文的校验提示
  const appendToBody = (extra: string): FieldError | null => {
    const next = text.trim() === '' ? `\n\n${extra}` : appendToNotes(text, extra)
    const e = bodyError(parseCapture(next).body)
    if (e) return e
    setText(next)
    setError(null)
    return null
  }
  const parsed = parseCapture(text)
  // 用法说明只看 `state_usage` 那一段，和标题无关；还没写标题时给一个占位，节点要一个合格的标题才肯预览
  const previewBase = { id: pendingId, title: parsed.title || '-', body: parsed.body, project: project.trim() }
  const keepState = formOf(repeat).keepState
  return (
    <form
      className="space-y-2"
      onSubmit={(e) => {
        e.preventDefault()
        void send()
      }}
      data-testid="capture-form"
    >
      <div className="flex items-end gap-2">
        <Textarea
          ref={area}
          // 完整的表单按内容增高（最多 6 行）：CSS 处理时折行的长行也算，不支持时按换行数；桌面的一行输入条（compact）始终一行
          rows={compact || autoSize || !text.includes('\n') ? 1 : Math.min(6, text.split('\n').length)}
          value={text}
          onChange={(e) => {
            setText(e.target.value)
            setError(null)
          }}
          onKeyDown={onKey}
          placeholder={t('todos.capturePlaceholder')}
          aria-label={t('todos.addTitle')}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
          readOnly={busy}
          className={cn('min-h-11 flex-1 resize-none py-2.5', autoSize && 'max-h-[calc(6lh+1.25rem+2px)] field-sizing-content placeholder-shown:field-sizing-fixed')}
          data-testid="capture-input"
        />
        <Button type="submit" variant="primary" disabled={!canSend || busy} aria-label={t('todos.send')} className="!size-11 shrink-0 justify-center !p-0" data-testid="capture-send">
          <Send className="size-4" aria-hidden />
        </Button>
      </div>
      {error ? (
        <p id={errorId} role="alert" className="text-sm text-danger" data-testid="capture-error">
          {fieldErrorText(t, error)}
        </p>
      ) : null}
      {/* 手机 / 「记一项」页：标签一列、控件一列，左边缘对齐、控件同宽；桌面的输入条（compact）里排成一行 */}
      <div className={compact ? 'flex flex-wrap items-center gap-2 text-xs text-fg-subtle' : 'grid grid-cols-[max-content_minmax(0,1fr)] items-center gap-x-3 gap-y-2 text-sm text-fg-muted'} data-testid="capture-options">
        {supporting.length > 1 ? (
          <Opt label={t('todos.toNode')} htmlFor={`${ids}-node`} compact={compact}>
            <Select id={`${ids}-node`} value={nodeId ?? ''} onValueChange={setPickedNode} className={compact ? 'w-auto max-w-40' : undefined} data-testid="capture-node">
              {spaces.hasGroups
                ? [...spaces.spaces.map((sp) => ({ label: sp.label, ids: sp.nodeIds.filter((id) => supporting.includes(id)) })), { label: '', ids: spaces.ungrouped.filter((id) => supporting.includes(id)) }]
                    .filter((g) => g.ids.length > 0)
                    .map((g) => (
                      <SelectGroup key={g.label || 'none'} label={g.label || t('spaces.noSpace')}>
                        {g.ids.map((id) => (
                          <SelectOption key={id} value={id}>
                            {nodeLabel(id)}
                          </SelectOption>
                        ))}
                      </SelectGroup>
                    ))
                : supporting.map((id) => (
                    <SelectOption key={id} value={id}>
                      {nodeLabel(id)}
                    </SelectOption>
                  ))}
            </Select>
          </Opt>
        ) : null}
        {nodeId && nodes[nodeId]?.info?.capabilities.twin ? (
          <Opt label={t('todos.handlerLabel')} htmlFor={`${ids}-handler`} compact={compact}>
            <Select id={`${ids}-handler`} value={handler} className={compact ? 'w-auto' : undefined} data-testid="capture-handler" onValueChange={(picked) => {
              const next = picked === 'twin' ? 'twin' : 'me'
              setHandler(next)
              try { localStorage.setItem('anycon.todoHandler', next) } catch {
                // 设备偏好不可写不影响记一项。
              }
            }}>
              <SelectOption value="me">{t('twin.me')}</SelectOption>
              <SelectOption value="twin">{t('twin.give')}</SelectOption>
            </Select>
          </Opt>
        ) : null}
        <Opt label={t('todos.project')} htmlFor={`${ids}-project`} compact={compact}>
          <Input id={`${ids}-project`} value={project} onChange={(e) => setProject(e.target.value)} list={`${ids}-projects`} className={compact ? '!h-control w-32' : undefined} placeholder={t('todos.none')} data-testid="capture-project" />
          <datalist id={`${ids}-projects`}>
            {projects.map((p) => (
              <option key={p} value={p} />
            ))}
          </datalist>
        </Opt>
        <Opt label={t('todos.due')} htmlFor={`${ids}-due`} compact={compact}>
          <Input id={`${ids}-due`} type="datetime-local" value={due} onChange={(e) => setDue(e.target.value)} className={compact ? '!h-control w-auto' : 'min-w-0'} data-testid="capture-due" />
        </Opt>
        {repeatSupported ? (
          <Opt label={t('todos.repeat.label')} compact={compact}>
            {/* 网格里每个下拉等分这一格，和上面的控件一样宽 */}
            <RepeatField value={repeat} onChange={(v) => { setRepeat(v); setError(null) }} intervalSupported={intervalSupported} testId="capture-repeat" className={compact || intervalSupported ? undefined : 'grid auto-cols-fr grid-flow-col gap-1.5'} />
          </Opt>
        ) : null}
        {/* 桌面输入条（compact）里放不下，只在完整的表单里有 */}
        {!compact && intervalSupported && repeat !== '' ? (
          <>
            <span aria-hidden />
            <AutoCloseField value={repeat} onChange={(v) => { setRepeat(v); setError(null) }} testId="capture-repeat" />
          </>
        ) : null}
        {!compact && nodeId && stateSupported && repeat !== '' ? (
          <>
            <span aria-hidden />
            <div className="space-y-2">
              <KeepStateField nodeId={nodeId} value={repeat} onChange={(v) => { setRepeat(v); setError(null) }} base={previewBase} onAppend={appendToBody} testId="capture-repeat" />
              {keepState ? <StateExamples onAppend={appendToBody} testId="capture-state-examples" /> : null}
            </div>
          </>
        ) : null}
      </div>
      {supporting.length > 1 && nodeId ? (
        <p className="text-xs text-fg-subtle" data-testid="capture-target">
          {spaceLabelOf(spaces, nodeId) ? t('todos.willGoToSpace', { node: nodeLabel(nodeId), space: spaceLabelOf(spaces, nodeId) }) : t('todos.willGoTo', { node: nodeLabel(nodeId) })}
        </p>
      ) : null}
    </form>
  )
}

/**
 * 一个可选项：`compact`（桌面输入条）时标签和控件挤在一行；否则是网格里的两格（标签一格、控件一格），标签不换行。
 * 没有 `htmlFor` 的（重复规则是几个控件，各自有 `aria-label`）标签只是文字。
 */
function Opt({ label, htmlFor, compact, children }: { label: string; htmlFor?: string; compact?: boolean; children: ReactNode }) {
  const text = htmlFor ? <label htmlFor={htmlFor} className="whitespace-nowrap">{label}</label> : <span className="whitespace-nowrap">{label}</span>
  if (compact) {
    return (
      <div className="flex items-center gap-1.5">
        {text}
        {children}
      </div>
    )
  }
  return (
    <>
      {text}
      <div className="min-w-0">{children}</div>
    </>
  )
}
