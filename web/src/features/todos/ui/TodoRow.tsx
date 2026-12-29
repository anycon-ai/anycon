import { useRef, useState, type PointerEvent } from 'react'
import { ArrowRightLeft, Bot, Check, CircleDashed, MoreHorizontal, RotateCcw, Trash2, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import type { FlowRun } from '@/protocol'
import { autoResumeAt, flowName, pauseText } from '@/features/flows/labels'
import { shortResumeText } from '@/features/flows/resume'
import { latestActiveRun, useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { formatDateTime } from '@/lib/format'
import { Chip } from '@/ui/Misc'
import { Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from '@/ui/Menu'
import { cn } from '@/ui/cn'
import { LONG_PRESS_MS, LONG_PRESS_SLOP, swipeOffset, swipeVerdict } from '../swipe'
import { HandlerChip, LinkedStatus } from './ActivityBits'
import { RepeatFromBadge, repeatSummary } from './RepeatBits'
import { activityOf } from '../activity'
import { isKnownFlowReason } from '../flowReasons'
import { isAgentSource, isOtherSource } from '../source'
import { isClosed, type ViewTodo } from '../types'
import { cleanOneLine } from '../validate'

export interface TodoRowProps {
  item: ViewTodo
  /** 勾了多个节点时标出节点名。 */
  nodeName?: string
  selected: boolean
  /** 这一项有没保存的编辑（详情里写了一半）。 */
  hasDraft?: boolean
  multi: boolean
  checked: boolean
  onOpen: () => void
  onToggleCheck: () => void
  onDone: (undo: boolean) => void
  onReopen: () => void
  onDrop: () => void
  onDelete: () => void
  /** 有别的支持清单的节点时才给：菜单里的「移到另一个节点…」。 */
  onMove?: () => void
}

/**
 * 这一项没结束的流程运行在行里写的话。窄屏上这一行会被截断，按有用的先后排：在等什么、派发次数、流程名。
 * `text` 是行上看得见的；到点自己恢复时它把原因放在时刻前面并缩短时间（`shortResumeText`），`full` 是带完整日期时间的整句，
 * 给悬停提示和读屏。别的情况两者相同。
 * `waiting`：这一项是「等你决定」。这时即使运行到点会自己恢复，也先写「等你决定」，免得看着像什么都不用做；
 * 恢复时刻已经过了（到点没恢复上）就不再说会自动恢复。
 */
function flowLine(t: TFunction, run: FlowRun, lang: string, waiting: boolean): { text: string; full: string } {
  const state: string[] = []
  let brief: string[] | undefined
  const pause = run.status === 'paused' ? run.pause : undefined
  if (pause) {
    const format = (ms: number): string => formatDateTime(ms, lang)
    const reason = isKnownFlowReason(pause.reason) || pause.reason === 'user' ? pauseText(t, pause, format, { roles: run.roles, checks: run.checks }).label : undefined
    const at = autoResumeAt(run)
    if (at !== undefined && !(waiting && at <= Date.now())) {
      if (waiting) state.push(t('todos.activity.waiting'))
      brief = [...state, shortResumeText(t, pause, at, lang)]
      state.push(t('flows.autoResume', { time: format(at) }))
    } else if (pause.reason !== 'user') {
      // 「手动暂停」本身就说了是暂停，不再在前面写一遍「已暂停」
      state.push(t('flows.runStatus.paused'))
    }
    if (reason) state.push(reason)
  } else if (run.status === 'paused' || run.status === 'waiting') {
    state.push(t(`flows.runStatus.${run.status}`))
  } else if (run.hold === 'node_paused' || run.hold === 'capacity' || run.hold === 'judge') {
    state.push(t(`flows.hold.${run.hold}`))
  }
  const name = flowName(t, run.flow_id, run.flow_name)
  const dispatches = t('flows.dispatches', { used: run.dispatches, limit: run.limits.max_dispatches })
  const text = [...(brief ?? state), dispatches, name].join(' · ')
  return { text, full: brief ? [...state, dispatches, name].join(' · ') : text }
}

/**
 * 清单页的一行。点一下打开详情；手机上向左滑 = 完成（5 秒撤销），长按（和右边的「⋯」按钮）= 同样的动作菜单：每个滑动动作都有按钮。
 * 多选（`X`）时行首是勾选框。标题是用户 / agent 的文字，一律按文本显示（去掉控制字符和双向控制符）。
 */
export function TodoRow({ item, nodeName, selected, hasDraft, multi, checked, onOpen, onToggleCheck, onDone, onReopen, onDrop, onDelete, onMove }: TodoRowProps) {
  const { t, i18n } = useTranslation()
  const [dx, setDx] = useState(0)
  const [menu, setMenu] = useState(false)
  // 长按弹出菜单之后手指抬起会再产生一个 click：吞掉它，不然菜单一开就被「打开这一项」盖掉
  const longPressed = useRef(false)
  const start = useRef<{ x: number; y: number; timer: ReturnType<typeof setTimeout> | null; id: number } | null>(null)
  const closed = isClosed(item.state)
  // 周期项（模板）的动作换成说清楚对模板做什么的措辞（停止重复 / 恢复重复 / 删除周期项）
  const template = !!item.repeat
  const agent = isAgentSource(item.source)
  const other = isOtherSource(item.source)
  // 只看浏览器手里没结束的运行（`useFlowRuns`），不为每一行读运行详情
  const flowSupported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.flow === true)
  const run = useFlowRuns((s) => latestActiveRun(s.nodes[item.node_id], item.id))
  // 关闭的行不写：离线排队的关闭还没送到节点时，运行还留在列表里
  const flow = flowSupported && run && !closed ? flowLine(t, run, i18n.language, activityOf(item) === 'waiting') : undefined

  const clearTimer = (): void => {
    if (start.current?.timer) clearTimeout(start.current.timer)
    if (start.current) start.current.timer = null
  }
  const down = (e: PointerEvent): void => {
    // 多选时不滑动、不长按（行就是个勾选框）
    if (e.pointerType !== 'touch' || multi) return
    const timer = setTimeout(() => {
      longPressed.current = true
      start.current = null
      setDx(0)
      setMenu(true)
    }, LONG_PRESS_MS)
    start.current = { x: e.clientX, y: e.clientY, timer, id: e.pointerId }
  }
  const move = (e: PointerEvent): void => {
    const s = start.current
    if (!s || s.id !== e.pointerId) return
    const mx = e.clientX - s.x
    const my = e.clientY - s.y
    if (Math.hypot(mx, my) > LONG_PRESS_SLOP) clearTimer()
    setDx(swipeOffset(mx, my))
  }
  const up = (e: PointerEvent): void => {
    const s = start.current
    clearTimer()
    start.current = null
    if (!s || s.id !== e.pointerId) return
    const v = swipeVerdict(e.clientX - s.x, e.clientY - s.y, e.pointerType)
    setDx(0)
    if (v === 'done' && !closed) onDone(true)
  }
  const cancel = (): void => {
    clearTimer()
    start.current = null
    setDx(0)
  }

  // 周期项（模板）这一行写规则和下一次的时间；已关闭的模板只写规则
  const repeatLine = item.repeat ? (closed ? repeatSummary(t, i18n.language, { ...item.repeat, next_ms: null }) : repeatSummary(t, i18n.language, item.repeat)) : undefined
  // 已关闭的行写这一项开始的时间（记下 / 周期项复制出来的那一刻，`created_ms`）：关闭的项多是一串同名的周期副本，靠它分辨哪一次
  const startedLine = closed ? t('todos.startedAt', { time: formatDateTime(item.created_ms, i18n.language) }) : undefined
  const meta = [item.project, nodeName, repeatLine, startedLine, item.due_ms ? t('todos.dueAt', { time: formatDateTime(item.due_ms, i18n.language) }) : undefined].filter(Boolean).join(' · ')
  // 整行 overflow-hidden（左右滑动时把移出去的部分裁掉）：里面按钮的焦点框往里画（-outline-offset-2），不然三边被裁掉
  return (
    <li className={cn('relative select-none overflow-hidden rounded-lg border', selected ? 'border-accent bg-accent-subtle' : 'border-border bg-surface')} data-testid="todo-row" data-id={item.id} data-state={item.state} data-selected={selected ? 'true' : undefined}>
      <div className="flex items-stretch" style={{ transform: dx ? `translateX(${dx}px)` : undefined, touchAction: 'pan-y' }} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={cancel} onContextMenu={(e) => { if ((e.nativeEvent as unknown as { pointerType?: string }).pointerType === 'touch') e.preventDefault() }}>
        {multi ? (
          <label className="grid min-h-11 w-11 shrink-0 cursor-pointer place-items-center">
            <input type="checkbox" checked={checked} onChange={onToggleCheck} aria-label={t('todos.select', { title: cleanOneLine(item.title, 60) })} className="size-4 accent-[var(--accent)]" data-testid="todo-check" />
          </label>
        ) : null}
        <button
          type="button"
          data-todo-focus
          onClick={() => {
            if (longPressed.current) {
              longPressed.current = false
              return
            }
            if (multi) onToggleCheck()
            else onOpen()
          }}
          aria-current={selected ? 'true' : undefined}
          className={cn('flex min-h-11 min-w-0 flex-1 items-start gap-2 rounded-lg px-3 py-2.5 text-left focus-visible:-outline-offset-2 active:scale-[0.99]', !selected && 'hover:bg-bg-hover')}
          data-testid="todo-main"
        >
          {/* 选中 / 光标所在的行整张卡换底色和边框色，不加行首标记：加标记会把标题挤开，选中时行会跳 */}
          <span className={cn('min-w-0 flex-1', closed && 'text-fg-subtle')}>
            <span className={cn('block truncate font-medium [overflow-wrap:anywhere]', closed && 'line-through')}>{cleanOneLine(item.title)}</span>
            {flow || meta ? (
              <span className="mt-0.5 block truncate text-xs text-fg-subtle">
                {flow ? (
                  <span data-testid="todo-flow" title={flow.full}>
                    {flow.full === flow.text ? (
                      flow.text
                    ) : (
                      <>
                        <span aria-hidden>{flow.text}</span>
                        <span className="sr-only">{flow.full}</span>
                      </>
                    )}
                  </span>
                ) : null}
                {flow && meta ? ' · ' : null}
                {meta}
              </span>
            ) : null}
          </span>
          <LinkedStatus item={item} />
          <HandlerChip item={item} />
          <RepeatFromBadge item={item} />
          {agent ? (
            <Chip tone="info" icon={<Bot className="size-3" aria-hidden />} testId="todo-agent">
              {t('todos.byAgent')}
            </Chip>
          ) : null}
          {other ? (
            <Chip tone="info" icon={<Bot className="size-3" aria-hidden />} testId="todo-auto">
              {t('todos.byOther')}
            </Chip>
          ) : null}
          {hasDraft ? (
            <Chip tone="warning" testId="todo-draft">
              {t('todos.unsavedEdit')}
            </Chip>
          ) : null}
          {item.failed ? (
            <Chip tone="danger" testId="todo-failed">
              {t('todos.notSaved')}
            </Chip>
          ) : item.unsynced ? (
            <Chip tone="warning" icon={<CircleDashed className="size-3" aria-hidden />} testId="todo-unsynced">
              {t('todos.notSynced')}
            </Chip>
          ) : null}
        </button>
        <Menu open={menu} onOpenChange={setMenu}>
          <MenuTrigger asChild>
            <button type="button" aria-label={t('todos.actions', { title: cleanOneLine(item.title, 60) })} className="grid min-h-11 w-11 shrink-0 place-items-center rounded-lg text-fg-subtle hover:text-fg focus-visible:-outline-offset-2" data-testid="todo-menu">
              <MoreHorizontal className="size-4" aria-hidden />
            </button>
          </MenuTrigger>
          <MenuContent align="end" className="w-52">
            <MenuItem icon={<Check className="size-4" />} onSelect={onOpen} testId="todo-act-open">
              {t('todos.open')}
            </MenuItem>
            {closed ? (
              <MenuItem icon={<RotateCcw className="size-4" />} onSelect={onReopen} testId="todo-act-reopen">
                {t(template ? 'todos.repeat.resume' : 'todos.reopen')}
              </MenuItem>
            ) : (
              <>
                <MenuItem icon={<Check className="size-4" />} onSelect={() => onDone(true)} testId="todo-act-done">
                  {t(template ? 'todos.repeat.stop' : 'todos.done')}
                </MenuItem>
                {/* 周期项只有「重复 / 停了」两种：「不做了」和「停止重复」是同一件事，不重复列 */}
                {template ? null : (
                  <MenuItem icon={<X className="size-4" />} onSelect={onDrop} testId="todo-act-drop">
                    {t('todos.drop')}
                  </MenuItem>
                )}
              </>
            )}
            {onMove ? (
              <MenuItem icon={<ArrowRightLeft className="size-4" />} onSelect={onMove} testId="todo-act-move">
                {t('spaces.move.title')}
              </MenuItem>
            ) : null}
            <MenuSeparator />
            <MenuItem icon={<Trash2 className="size-4" />} danger onSelect={onDelete} testId="todo-act-delete">
              {t(template ? 'todos.repeat.delete' : 'todos.delete')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </div>
    </li>
  )
}
