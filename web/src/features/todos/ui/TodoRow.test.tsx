// 清单行的触控行为（spec/web.md § 4.12）：长按弹菜单、抬手后的 click 不再「打开这一项」、多选时不滑动不长按、行不可选中文字。
import { act, fireEvent, render, screen } from '@testing-library/react'
import i18next from 'i18next'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { formatDateTime, formatShortDateTime } from '@/lib/format'
import { handleFlowRunChanged, resetFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { flowRun, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { LONG_PRESS_MS } from '../swipe'
import type { ViewTodo } from '../types'
import { TodoRow } from './TodoRow'

const item = (): ViewTodo => ({ ...todoItem({ id: 'a', title: 'row' }), node_id: 'n1', unsynced: false })
const handlers = () => ({ onOpen: vi.fn(), onToggleCheck: vi.fn(), onDone: vi.fn(), onReopen: vi.fn(), onDrop: vi.fn(), onDelete: vi.fn() })
const touch = (el: Element, type: 'Down' | 'Move' | 'Up', x: number, y = 0) => fireEvent[`pointer${type}` as 'pointerDown'](el, { pointerId: 1, pointerType: 'touch', clientX: x, clientY: y })

beforeEach(() => vi.useFakeTimers())
afterEach(() => vi.useRealTimers())

describe('TodoRow touch behaviour', () => {
  it('a long press opens the action menu, and the click that follows the lift does not also open the item', () => {
    const h = handlers()
    render(<TodoRow item={item()} selected={false} multi={false} checked={false} {...h} />)
    const strip = screen.getByTestId('todo-main').parentElement!
    touch(strip, 'Down', 100)
    act(() => void vi.advanceTimersByTime(LONG_PRESS_MS + 20))
    touch(strip, 'Up', 100)
    fireEvent.click(screen.getByTestId('todo-main'))
    expect(h.onOpen).not.toHaveBeenCalled()
    expect(screen.getByRole('menu')).toBeInTheDocument()
  })

  it('an ordinary tap still opens the item', () => {
    const h = handlers()
    render(<TodoRow item={item()} selected={false} multi={false} checked={false} {...h} />)
    fireEvent.click(screen.getByTestId('todo-main'))
    expect(h.onOpen).toHaveBeenCalledTimes(1)
  })

  it('in multi-select mode a swipe or a long press does nothing (the row is a checkbox); a tap toggles it', () => {
    const h = handlers()
    render(<TodoRow item={item()} selected={false} multi checked={false} {...h} />)
    const strip = screen.getByTestId('todo-main').parentElement!
    touch(strip, 'Down', 300)
    touch(strip, 'Move', 100)
    touch(strip, 'Up', 100)
    expect(h.onDone).not.toHaveBeenCalled()
    touch(strip, 'Down', 100)
    act(() => void vi.advanceTimersByTime(LONG_PRESS_MS + 20))
    expect(screen.queryByRole('menu')).toBeNull()
    fireEvent.click(screen.getByTestId('todo-main'))
    expect(h.onToggleCheck).toHaveBeenCalledTimes(1)
    expect(h.onOpen).not.toHaveBeenCalled()
  })

  it('the row does not let the text be selected (select-none)', () => {
    render(<TodoRow item={item()} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(screen.getByTestId('todo-row').className).toMatch(/select-none/)
  })

  it('a closed row shows when the item started; an open row does not', () => {
    const created = Date.UTC(2026, 0, 2, 3, 4)
    const closed: ViewTodo = { ...item(), state: 'done', created_ms: created, closed_ms: created + 60_000 }
    const { unmount } = render(<TodoRow item={closed} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(screen.getByTestId('todo-main')).toHaveTextContent(`started ${formatDateTime(created, 'en')}`)
    unmount()
    render(<TodoRow item={{ ...item(), created_ms: created }} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(screen.getByTestId('todo-main')).not.toHaveTextContent('started')
  })

  it('a row with a half-written edit carries a visible chip', () => {
    render(<TodoRow item={item()} selected={false} hasDraft multi={false} checked={false} {...handlers()} />)
    expect(screen.getByTestId('todo-draft')).toHaveTextContent('Unsaved edit')
  })
})

describe('the source chip', () => {
  const withSource = (kind: string): ViewTodo => ({ ...item(), source: { kind } as never })

  it('an agent item has the agent chip; a source this version does not know is shown as added automatically; a person’s item has neither', () => {
    vi.useRealTimers()
    const h = handlers()
    const { rerender } = render(<TodoRow item={withSource('agent')} selected={false} multi={false} checked={false} {...h} />)
    expect(screen.getByTestId('todo-agent')).toBeInTheDocument()
    expect(screen.queryByTestId('todo-auto')).toBeNull()
    rerender(<TodoRow item={withSource('twin')} selected={false} multi={false} checked={false} {...h} />)
    expect(screen.queryByTestId('todo-agent')).toBeNull()
    expect(screen.getByTestId('todo-auto')).toHaveTextContent('Added automatically')
    rerender(<TodoRow item={withSource('device')} selected={false} multi={false} checked={false} {...h} />)
    expect(screen.queryByTestId('todo-agent')).toBeNull()
    expect(screen.queryByTestId('todo-auto')).toBeNull()
  })
})

describe('TodoRow with an unfinished flow run', () => {
  const at = Date.UTC(2026, 0, 2, 3, 4)
  const node = (flow: boolean) => useNodes.setState({ byId: { n1: nodeEntry({ id: 'n1', info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow } }) }) } })
  const row = () => render(<TodoRow item={{ ...item(), id: 't1', project: 'proj' }} selected={false} multi={false} checked={false} {...handlers()} />)
  const put = (over: Parameters<typeof flowRun>[0]) => handleFlowRunChanged('n1', { run: flowRun({ dispatches: 3, ...over }) })
  const name = '3 of 74 dispatches used · Plan, build, review'
  const shortName = '3/74 dispatches · Plan, build, review'
  const parts = () => screen.getByTestId('todo-flow').querySelector('[aria-hidden]')!
  const shown = () => parts().textContent?.replace(/ · proj$/, '')
  beforeEach(() => {
    resetFlowRuns()
    node(true)
  })

  it('a running run shows its name and dispatch count before the project', () => {
    put({})
    row()
    expect(shown()).toBe(shortName)
    const flow = screen.getByTestId('todo-flow')
    expect(flow).toHaveAttribute('title', name)
    expect([...parts().querySelectorAll('span')].map((part) => part.textContent)).toEqual([
      '3/74 dispatches', ' · Plan, build, review', ' · proj',
    ])
    expect(parts()).toHaveClass('max-md:max-h-[2lh]')
    expect(parts().firstElementChild).toHaveClass('max-md:whitespace-pre')
    expect(flow.querySelector('.sr-only')!.textContent).toBe(`${name} · proj`)
  })

  it.each([
    ['usage_limit', 'Usage limit'],
    ['agent_unavailable', 'Agent unavailable'],
    ['node_unavailable', 'Node unavailable'],
  ] as const)('a %s pause that resumes by itself says why first, and keeps the full sentence in title and for screen readers', (reason, short) => {
    put({ status: 'paused', pause: { reason, resume_at_ms: at } })
    row()
    expect(shown()).toBe(`${short} · resumes ${formatShortDateTime(at, 'en')} · ${shortName}`)
    const line = screen.getByTestId('todo-flow')
    const full = line.getAttribute('title')!
    expect(full.startsWith(`Resumes automatically at ${formatDateTime(at, 'en')} · `)).toBe(true)
    expect(full.endsWith(name)).toBe(true)
    expect(full).not.toContain('Paused')
    expect(line.querySelector('.sr-only')!.textContent).toBe(`${full} · proj`)
  })

  const today = new Date(2026, 11, 30, 9, 0)
  const tomorrow = new Date(2026, 11, 31, 9, 0)
  const nextYear = new Date(2027, 0, 2, 9, 0)
  it.each([
    ['en', 'running', undefined, '12/74 dispatches · Plan, build, review'],
    ['en', 'waiting', undefined, 'Waiting for an answer · 12/74 dispatches · Plan, build, review'],
    ['en', 'paused', today, 'Usage limit · resumes 9:00 AM · 12/74 dispatches · Plan, build, review'],
    ['en', 'paused', tomorrow, 'Usage limit · resumes Dec 31 9:00 AM · 12/74 dispatches · Plan, build, review'],
    ['en', 'paused', nextYear, 'Usage limit · resumes Jan 2, 2027 9:00 AM · 12/74 dispatches · Plan, build, review'],
    ['zh', 'running', undefined, '派发 12/74 · 规划、实现、审查'],
    ['zh', 'waiting', undefined, '等你答复 · 派发 12/74 · 规划、实现、审查'],
    ['zh', 'paused', today, '用量限额 · 09:00 自动恢复 · 派发 12/74 · 规划、实现、审查'],
    ['zh', 'paused', tomorrow, '用量限额 · 12/31 09:00 自动恢复 · 派发 12/74 · 规划、实现、审查'],
    ['zh', 'paused', nextYear, '用量限额 · 2027/1/2 09:00 自动恢复 · 派发 12/74 · 规划、实现、审查'],
  ] as const)('labels the compact dispatch count (%s, %s, %s)', async (lang, status, when, expected) => {
    vi.useFakeTimers({ toFake: ['Date'] })
    vi.setSystemTime(new Date(2026, 11, 30, 8, 0))
    await i18next.changeLanguage(lang)
    try {
      put({ status, dispatches: 12, pause: when ? { reason: 'usage_limit', resume_at_ms: when.getTime() } : undefined })
      row()
      expect(shown()).toBe(expected)
      if (when === tomorrow) {
        const chunks = [...parts().querySelectorAll('span')].map((part) => part.textContent)
        expect(chunks).toEqual(lang === 'en'
          ? ['Usage limit · resumes Dec 31 9:00 AM', ' · 12/74 dispatches', ' · Plan, build, review', ' · proj']
          : ['用量限额 · 12/31 09:00 自动恢复', ' · 派发 12/74', ' · 规划、实现、审查', ' · proj'])
      }
      const line = screen.getByTestId('todo-flow')
      const full = line.getAttribute('title')
      expect(full).toContain(lang === 'en' ? '12 of 74 dispatches used' : '已派发 12 / 74 次')
      expect(line.querySelector('.sr-only')!.textContent).toBe(`${full} · proj`)
    } finally {
      await i18next.changeLanguage('en')
      vi.useRealTimers()
    }
  })

  it.each([
    [{ status: 'waiting' }, 'Waiting for an answer'],
    [{ status: 'paused', pause: { reason: 'user' } }, 'Paused by a person'],
    [{ status: 'paused', pause: { reason: 'usage_limit' } }, 'Paused · the agent hit its usage limit'],
    [{ status: 'paused', pause: { reason: 'loop_max' } }, 'Paused · a loop ran out of rounds'],
    [{ status: 'paused', pause: { reason: 'merge_conflict' } }, 'Paused · merging has conflicts'],
    [{ status: 'paused', pause: { reason: 'taken_over' } }, 'Paused · someone took over the session'],
    [{ status: 'paused', pause: { reason: 'from_the_future' as never } }, 'Paused'],
    [{ status: 'running', hold: 'node_paused' }, 'Flows are paused on this node.'],
    [{ status: 'running', hold: 'capacity' }, 'Waiting for a session slot.'],
    [{ status: 'running', hold: 'judge' }, 'Waiting for the judgment backend to become available.'],
  ] as const)('a run that needs a person says so: %o', (over, status) => {
    put(over)
    row()
    expect(shown()).toBe(`${status} · ${shortName}`)
  })

  it('shows no line on a closed row, even while the run is still in the list (a close queued offline)', () => {
    put({ status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: at } })
    render(<TodoRow item={{ ...item(), id: 't1', state: 'done' as never }} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(screen.queryByTestId('todo-flow')).toBeNull()
  })

  it('takes the latest started run when the list has more than one', () => {
    put({ id: 'old', started_ms: 1, status: 'paused', pause: { reason: 'user' } })
    put({ id: 'new', started_ms: 2 })
    row()
    expect(shown()).toBe(shortName)
  })

  it('says it waits for a decision before the resume time when the item is waiting', () => {
    const later = Date.now() + 3_600_000
    put({ status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: later } })
    render(<TodoRow item={{ ...item(), id: 't1', activity: 'waiting' as never }} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(shown()).toBe(`Waiting for your decision · Usage limit · resumes ${formatShortDateTime(later, 'en')} · ${shortName}`)
    expect(screen.getByTestId('todo-flow').getAttribute('title')).toBe(`Waiting for your decision · Resumes automatically at ${formatDateTime(later, 'en')} · the agent hit its usage limit · ${name}`)
  })

  it.each([
    ['en', 'Waiting for your decision', 'Usage limit · resumes Dec 31 9:00 AM', '12/74 dispatches', 'Plan, build, review'],
    ['zh', '等你决定', '用量限额 · 12/31 09:00 自动恢复', '派发 12/74', '规划、实现、审查'],
  ])('keeps decision, other-day resume, and dispatch count in order in %s', async (lang, waiting, resume, count, flow) => {
    vi.setSystemTime(new Date(2026, 11, 30, 8, 0))
    await i18next.changeLanguage(lang)
    try {
      put({ status: 'paused', dispatches: 12, pause: { reason: 'usage_limit', resume_at_ms: tomorrow.getTime() } })
      render(<TodoRow item={{ ...item(), id: 't1', project: 'upload-service', activity: 'waiting' }} selected={false} multi={false} checked={false} {...handlers()} />)
      expect([...parts().querySelectorAll('span')].map((part) => part.textContent)).toEqual([
        waiting, ` · ${resume}`, ` · ${count}`, ` · ${flow}`, ' · upload-service',
      ])
      expect(screen.getByTestId('todo-flow')).toHaveAttribute('title', expect.stringContaining(lang === 'en' ? '12 of 74 dispatches used' : '已派发 12 / 74 次'))
    } finally {
      await i18next.changeLanguage('en')
    }
  })

  it('does not promise a resume when the item is waiting and the time has passed', () => {
    put({ status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: at } })
    render(<TodoRow item={{ ...item(), id: 't1', activity: 'waiting' as never }} selected={false} multi={false} checked={false} {...handlers()} />)
    expect(shown()).toBe(`Paused · the agent hit its usage limit · ${shortName}`)
  })

  it('shows nothing new without a run, after the run finished, or on a node without flows', () => {
    const first = row()
    expect(screen.queryByTestId('todo-flow')).toBeNull()
    act(() => put({}))
    expect(screen.getByTestId('todo-flow')).toBeInTheDocument()
    act(() => put({ status: 'done' }))
    expect(screen.queryByTestId('todo-flow')).toBeNull()
    first.unmount()
    put({})
    node(false)
    row()
    expect(screen.queryByTestId('todo-flow')).toBeNull()
  })
})
