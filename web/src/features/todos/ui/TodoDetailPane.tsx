import { useEffect, useMemo, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { copyText } from '@/lib/clipboard'
import { IntegrationTodoSource } from '@/features/integrations/Inbox'
import { cleanHintText } from '@/lib/hint'
import { resolveNodeParam } from '@/lib/ids'
import { useNodeFilter } from '@/lib/nodeFilter'
import { useSwitchToNode } from '@/lib/useSwitchToNode'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Spinner } from '@/ui/Misc'
import { draftKey, dirtyFields, useDrafts } from '../drafts'
import { addTodo, completeClosedWalk } from '../service'
import { fieldErrorText } from './errors'
import { dueFromInput } from './CaptureForm'
import { repeatFromInput } from '../repeat'
import type { FieldError } from '../validate'
import { nodeSupportsTodo, useTodoView, useTodos } from '../store'
import { TodoDetail } from './TodoDetail'

/** 地址里的 `:node`（短 id 或全长）解析成节点 id；`:todo` 是项的 id。桌面右半边和手机二级页共用这一套。 */
export function resolveTodoRoute(node: string, order: readonly string[]): string | undefined {
  return resolveNodeParam(node, order)
}

/**
 * 单项详情的内容，按地址里的 `:node/:todo` 解析，说清每一种「看不到」的原因：外壳还没读完节点、节点还没读完缓存（加载中）、
 * 不认识这个节点、这个节点不带清单、这一项不存在。节点不在左栏勾选里时照样显示，写明不在勾选里并给「显示这个节点」
 * （和「待处理」里同样的说明）。没收下的 agent 项显示「收下 / 丢掉」，不给编辑控件。
 */
export function TodoDetailPane({ node, todo }: { node: string; todo: string }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const loaded = useNodes((s) => s.loaded)
  const order = useNodes((s) => s.order)
  const nodeId = resolveTodoRoute(node, order)
  const entry = useNodes((s) => (nodeId ? s.byId[nodeId] : undefined))
  const supported = useNodes((s) => (nodeId ? nodeSupportsTodo(nodeId) : false) && !!s.byId[nodeId ?? ''])
  const hydrated = useTodos((s) => (nodeId ? s.nodes[nodeId]?.hydrated === true : false))
  const { selected } = useNodeFilter()
  const sw = useSwitchToNode(nodeId ?? '')
  const ids = useMemo(() => (nodeId ? [nodeId] : []), [nodeId])
  const item = useTodoView(ids).find((v) => v.id === todo)
  const online = entry?.conn === 'ready'

  if (!loaded) return <Loading />
  if (!nodeId || !entry) return <Note testId="todo-unknown-node">{t('todos.unknownNode')}</Note>
  // 还没拿到过 `node.info`（刚连上）时不能断言「不支持」：等同步
  if (!entry.info) return <Loading />
  if (!supported) return <Note testId="todo-unsupported-node">{t('todos.nodeUnsupported', { node: cleanHintText(entry.name) || nodeId.slice(0, 8) })}</Note>
  if (!hydrated) return <Loading />
  if (!item) return <Gone nodeId={nodeId} todo={todo} />
  return (
    <div className="space-y-3">
      {!selected.includes(nodeId) ? (
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-bg-subtle px-2.5 py-1.5 text-sm" data-testid="todo-outside-note">
          <span className="min-w-0 flex-1">{sw.spaceLabel ? t('spaces.outsideSpace', { space: sw.spaceLabel }) : t('todos.outsideFilter', { node: cleanHintText(entry.name) || nodeId.slice(0, 8) })}</span>
          <Button size="sm" variant="outline" className="max-md:min-h-11" onClick={sw.switchTo} data-testid={sw.spaceLabel ? 'todo-switch-space' : 'todo-show-node'}>
            {sw.spaceLabel ? t('spaces.switchToSpace') : t('inbox.showNode')}
          </Button>
        </div>
      ) : null}
      <TodoDetail key={`${item.node_id}:${item.id}`} item={item} online={online} onDeleted={() => void navigate({ to: '/todos', replace: true })} />
      <IntegrationTodoSource key={`integration:${nodeId}:${todo}`} nodeId={nodeId} todoId={todo} />
    </div>
  )
}

function Loading() {
  return (
    <div className="flex justify-center py-8" role="status" data-testid="todo-loading">
      <Spinner className="size-6" />
    </div>
  )
}

function Note({ children, testId }: { children: string; testId: string }) {
  return (
    <p className="text-sm text-fg-subtle" role="status" data-testid={testId}>
      {children}
    </p>
  )
}

/** 这一项已经不在了。有没存的编辑时不能让文字跟着消失：显示出来，可以复制、存成一项新的、或丢掉。 */
function Gone({ nodeId, todo }: { nodeId: string; todo: string }) {
  const { t } = useTranslation()
  const key = draftKey(nodeId, todo)
  const draft = useDrafts((s) => s.drafts[key])
  const dirty = draft ? dirtyFields(draft).length > 0 : false
  const [error, setError] = useState<FieldError | null>(null)
  // 「不在没关闭的列表里」不等于「被删了」（别处关掉的项也不在里面）：先把已关闭的翻一遍，翻完还没有才算被删；
  // 找到了（是关闭的）它就出现在详情里，草稿跟着它。翻不完（离线）就一直是「正在确认」
  const checked = useTodos((s) => s.nodes[nodeId]?.closed.complete === true)
  const syncedAt = useTodos((s) => s.nodes[nodeId]?.syncedAt)
  useEffect(() => {
    if (!checked) void completeClosedWalk(nodeId)
  }, [checked, nodeId, syncedAt])
  // 没有要保住的文字：草稿不留着（不然 `beforeunload` 永远在问）
  useEffect(() => {
    if (draft && !dirty) useDrafts.getState().clear(key)
  }, [draft, dirty, key])
  if (!checked)
    return (
      <p className="text-sm text-fg-subtle" role="status" data-testid="todo-checking">
        {t('todos.checking')}
      </p>
    )
  if (!draft || !dirty) return <Note testId="todo-gone">{t('todos.gone')}</Note>
  const v = draft.values
  const all = [v.title, v.body].filter(Boolean).join('\n\n')
  return (
    <div className="space-y-3 rounded-md border border-warning/40 bg-warning-subtle p-3 text-sm" role="alert" data-testid="todo-orphan">
      <p className="font-medium">{t('todos.orphanTitle')}</p>
      <p className="text-fg-muted">{t('todos.orphanBody')}</p>
      <pre className="max-h-64 overflow-auto whitespace-pre-wrap rounded border border-border bg-surface p-2 [overflow-wrap:anywhere]" data-testid="todo-orphan-text">
        {all}
      </pre>
      {error ? (
        <p className="text-danger" data-testid="todo-orphan-error">
          {fieldErrorText(t, error)}
        </p>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" onClick={() => {
            // 这里是找回没保存文字的地方：复制失败要说出来（局域网 http 上没有 `navigator.clipboard`，`copyText` 会走退路）
            copyText(all).then(
              () => toast.success(t('common.copied')),
              () => toast.error(t('common.copyFailed')),
            )
          }} data-testid="todo-orphan-copy">
          {t('todos.copyText')}
        </Button>
        <Button
          size="sm"
          variant="primary"
          onClick={() => {
            void addTodo(nodeId, { title: v.title, body: v.body, project: v.project.trim() || null, due_ms: dueFromInput(v.due) ?? null, repeat: repeatFromInput(v.repeat ?? '') }).then((r) => {
              if (r.ok) useDrafts.getState().clear(key)
              else setError(r.error)
            })
          }}
          data-testid="todo-orphan-save"
        >
          {t('todos.saveAsNew')}
        </Button>
        <Button size="sm" variant="outline-danger" onClick={() => useDrafts.getState().clear(key)} data-testid="todo-orphan-discard">
          {t('todos.discardEdit')}
        </Button>
      </div>
    </div>
  )
}
