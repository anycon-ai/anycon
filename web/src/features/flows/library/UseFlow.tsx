import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { Link, useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { shortNodeId } from '@/lib/ids'
import { unreachableText } from '@/lib/unreachable'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Input } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { hasActiveRun } from '@/features/todos/runStop'
import { useTodos, useTodoView } from '@/features/todos/store'
import { isClosed, type ViewTodo } from '@/features/todos/types'
import { DispatchDialog } from '@/features/todos/ui/DispatchDialog'
import { cleanOneLine } from '@/features/todos/validate'
import type { Flow, FlowBounds } from '@/protocol'
import { understood } from '../model/issues'
import { useFlowRuns } from '../service'

/** 超过这么多项才给筛选框。 */
const FILTER_MIN = 9

/**
 * 流程详情里的「用这份流程…」（spec/web.md § 17.5）：选一个清单项，打开它的派发对话框并选中这份流程。
 * 用的是节点上保存的那一份，所以有没保存的改动时不能点（开始之后会离开编辑器）。
 * `row`：放在名称栏里（跟着名称栏的容器宽度排版）；不给是放在内置模板的横幅里。
 */
export function UseFlow({ node, flow, bounds, invalid, unsaved, row }: { node: string; flow: Flow; bounds?: FlowBounds | null; invalid: boolean; unsaved: boolean; row?: boolean }) {
  const { t } = useTranslation()
  const reasonId = useId()
  const navigate = useNavigate()
  const entry = useNodes(s => s.byId[node])
  const button = useRef<HTMLButtonElement>(null)
  const [picking, setPicking] = useState(false)
  // 选过的项各留一个派发对话框（关着，不卸载）：回执丢了的重试要靠对话框里记着的 `message_id`
  const [picked, setPicked] = useState<readonly string[]>([])
  const [openId, setOpenId] = useState<string>()
  const ids = useMemo(() => [node], [node])
  const items = useTodoView(ids)
  const openItem = openId ? items.find(todo => todo.id === openId) : undefined
  const available = !!openItem && !isClosed(openItem.state)
  // 对话框开着时这一项在别处关掉或删了：收起对话框并说明原因；之后重新打开这一项也不会自己弹回来
  useEffect(() => {
    if (!openId || available) return
    setOpenId(undefined)
    toast.info(t(openItem ? 'dispatch.errors.closed' : 'todos.gone'))
  }, [openId, available, openItem, t])
  // 两个对话框关掉时焦点都回到按钮上；从列表转到派发对话框的那一次不抢焦点
  const handingOver = useRef(false)
  const returnFocus = (event: Event): void => {
    event.preventDefault()
    if (!handingOver.current) button.current?.focus()
    handingOver.current = false
  }
  const capabilities = entry?.info?.capabilities
  const needsParallel = (bounds?.max_parallel ?? 1) > 1 || (understood(flow, true) && !understood(flow, false))
  const reason = unsaved ? t('flows.useSaveFirst')
    : entry?.conn !== 'ready' || entry.versionMismatch ? unreachableText(t, entry?.conn, 'dispatch.blocked.offline')
    : capabilities?.flow !== true || (needsParallel && capabilities.flow_parallel !== true) ? t('flows.useUnsupported')
    : invalid ? t('flows.invalidFlow') : null
  const trigger = <>
    <Button ref={button} size="sm" className={cn('pointer-coarse:h-11', row && 'shrink-0 @3xl:order-3')} disabled={!!reason} aria-describedby={reason ? reasonId : undefined} onClick={() => setPicking(true)} data-testid="flow-use">
      {t('flows.use')}
    </Button>
    {reason && <p id={reasonId} className={cn('text-xs text-fg-muted', row ? 'min-w-0 flex-1 self-center @3xl:self-end @3xl:py-2 @3xl:order-1 @3xl:w-44 @3xl:flex-none @3xl:text-right' : 'w-full')} data-testid="flow-use-reason">{reason}</p>}
  </>
  return <>
    {row ? <div className="order-last flex basis-full items-center gap-2 @3xl:contents">{trigger}</div> : trigger}
    {picking && <TodoPicker node={node} items={items} close={() => setPicking(false)} onCloseAutoFocus={returnFocus} pick={id => {
      handingOver.current = true
      setPicking(false)
      setPicked(list => list.includes(id) ? list : [...list, id])
      setOpenId(id)
    }} />}
    {picked.map(id => {
      const item = items.find(todo => todo.id === id)
      return item && <DispatchDialog key={id} item={item} open={openId === id && !isClosed(item.state)} initialFlow={flow.id ?? undefined}
        onOpenChange={open => { if (!open) setOpenId(undefined) }} onCloseAutoFocus={returnFocus}
        onStarted={() => void navigate({ to: '/todos/$node/$todo', params: { node: shortNodeId(node, useNodes.getState().order), todo: id } })} />
    })}
  </>
}

function TodoPicker({ node, items, close, pick, onCloseAutoFocus }: { node: string; items: ViewTodo[]; close: () => void; pick: (id: string) => void; onCloseAutoFocus: (e: Event) => void }) {
  const { t } = useTranslation()
  const [query, setQuery] = useState('')
  const list = useTodos(s => s.nodes[node])
  const supportsTodo = useNodes(s => s.byId[node]?.info?.capabilities.todo === true)
  const syncFailed = useNodes(s => s.byId[node]?.syncFailed === true)
  // 订阅运行列表：运行开始 / 结束时列表跟着变
  useFlowRuns(s => s.nodes[node])
  // 周期项是模板、Twin 记的项不能走流程（和派发对话框一致）
  const open = items.filter(todo => !isClosed(todo.state) && !todo.repeat && todo.source?.kind !== 'twin')
  const free = open.filter(todo => !hasActiveRun(todo)).sort((a, b) => b.created_ms - a.created_ms)
  const needle = query.trim().toLowerCase()
  const shown = needle ? free.filter(todo => `${todo.title}\n${todo.project ?? ''}`.toLowerCase().includes(needle)) : free
  const hydrated = list?.hydrated === true
  // 节点上的清单还没读完：缓存里有什么先列什么，没有就不能说「没有可选的项」
  const reading = !hydrated || (supportsTodo && (list.syncing || (!list.synced && !syncFailed)))
  const incomplete = !reading && syncFailed && list?.synced !== true
  return <Dialog open onOpenChange={o => { if (!o) close() }} title={t('flows.usePick')} closeLabel={t('common.close')} testId="flow-use-dialog" onCloseAutoFocus={onCloseAutoFocus}>
    <div className="space-y-3 text-sm">
      {(free.length >= FILTER_MIN || query !== '') && <Input value={query} onChange={event => setQuery(event.target.value)} placeholder={t('flows.useFilter')} aria-label={t('flows.useFilter')} autoCapitalize="off" spellCheck={false} data-testid="flow-use-filter" />}
      {!hydrated || (!free.length && (reading || incomplete)) ? null : !free.length ? <>
        <p data-testid="flow-use-empty">{t('flows.useNone')}</p>
        <Link to="/todos" className="inline-flex min-h-control items-center font-medium text-accent-text underline pointer-coarse:min-h-11">{t('flows.useGoToList')}</Link>
      </> : !shown.length ? <p role="status" className="text-fg-muted">{t('flows.useNoMatch')}</p> : (
        <ul className="scroll-thin max-h-[50dvh] overflow-y-auto rounded-md border border-border">
          {shown.map(todo => <li key={todo.id} className="border-t border-border first:border-t-0">
            <button type="button" className="min-h-control w-full px-3 py-2 text-left [overflow-wrap:anywhere] hover:bg-bg-hover pointer-coarse:min-h-11" onClick={() => pick(todo.id)} data-testid="flow-use-row">
              <span className="block">{cleanOneLine(todo.title)}</span>
              {todo.project && <span className="block text-xs text-fg-muted">{cleanOneLine(todo.project)}</span>}
            </button>
          </li>)}
        </ul>
      )}
      {reading && <p role="status" className="text-fg-muted" data-testid="flow-use-reading">{t('common.loading')}</p>}
      {incomplete && <p role="status" className="text-fg-muted" data-testid="flow-use-incomplete">{t('flows.useListIncomplete')}</p>}
      {hydrated && open.length > free.length && <p className="text-xs text-fg-muted" data-testid="flow-use-omitted">{t('flows.useBusyOmitted')}</p>}
    </div>
  </Dialog>
}
