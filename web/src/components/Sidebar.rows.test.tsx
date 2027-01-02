// 左栏会话行的标题、模型和分支、状态及行尾标记（web/DESIGN.md「左栏的会话行」）。
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import { mockAgent, nodeEntry, project, resetSeq, summary, todoItem, worktree } from '@/test/factories'
import { useTodos } from '@/features/todos/store'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'

const params = vi.hoisted((): Record<string, string> => ({ node: 'nnnnnnnn' }))
const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, params))
vi.mock('@/api/queries', () => ({
  useMe: () => ({ data: undefined }),
  useDevices: () => ({ data: undefined, dataUpdatedAt: 0 }),
  useConfig: () => ({ data: { mode: 'multi', protocol_version: 1, version: '0.4.3', login_methods: ['email'] } }),
  logout: vi.fn(),
}))

import { Sidebar } from './Sidebar'

const NODE = 'n'.repeat(32)
const NOW = new Date(2026, 11, 16, 10, 0).getTime()

const row = (over: Parameters<typeof summary>[0]): SessionItem => ({ ...summary({ project: 'app', updated_at_ms: NOW - 5 * 60_000, ...over }), node_id: NODE, cached_seq: 0 })
const mount = (sessions: SessionItem[]) => {
  useSessions.setState({ list: Object.fromEntries(sessions.map((s) => [s.id, s])), pending: {}, open: {} })
  return render(<QueryClientProvider client={new QueryClient()}>{(<Sidebar nodeId={NODE} />) as ReactNode}</QueryClientProvider>)
}
const rowOf = (title: string): HTMLElement => screen.getAllByTestId('sidebar-session').find((r) => r.textContent?.includes(title))!

beforeEach(async () => {
  resetSeq()
  delete params.session
  vi.useFakeTimers({ toFake: ['Date'] })
  vi.setSystemTime(NOW)
  await i18n.changeLanguage('en')
  useTodos.setState({ nodes: {} })
  usePrefs.setState({ sidebarOpen: true, sidebarNodes: null, sidebarRecent: false, sidebarActiveOnly: false, sidebarDetails: false })
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent(), mockAgent({ id: 'codex', label: 'Codex' })], projects: [project({ name: 'app' }), project({ name: 'docs' })] }) },
    order: [NODE],
    loaded: true,
  })
})
afterEach(() => vi.useRealTimers())

describe('sidebar session rows', () => {
  it('with one agent in the list there is no agent glyph on any row', () => {
    mount([row({ id: 'a', title: 'First' }), row({ id: 'b', title: 'Second' })])
    for (const r of screen.getAllByTestId('sidebar-session')) expect(r.querySelector('[data-agent-glyph]')).toBeNull()
    act(() => usePrefs.setState({ sidebarDetails: true }))
    for (const r of screen.getAllByTestId('sidebar-session')) expect(r.querySelector('[data-agent-glyph]')).toBeNull()
  })

  it('shows mixed agent glyphs before the title, or before the model in two-line mode, and always names each agent once', async () => {
    const user = userEvent.setup()
    mount([row({ id: 'a', title: 'First', agent: 'mock' }), row({ id: 'b', title: 'Second', agent: 'codex', settings: { model: 'codex-large' } })])
    const first = rowOf('First')
    const second = rowOf('Second')
    expect(first.querySelector('[data-agent-glyph="mock"]')).not.toBeNull()
    expect(second.querySelector('svg[data-agent-glyph="codex"] path')).not.toBeNull()
    expect(second.querySelector('[data-agent-glyph]')).toHaveAttribute('aria-hidden')
    expect(within(second).getByText('Codex')).toHaveClass('sr-only')
    const toggle = screen.getByRole('button', { name: 'Show model and branch' })
    await user.click(toggle)
    // 每行仍只有一个图标，挪到了第二行的模型（或 agent 名）前面
    for (const [r, text] of [[first, 'Mock'], [second, 'codex-large']] as const) {
      const glyphs = r.querySelectorAll('[data-agent-glyph]')
      expect(glyphs).toHaveLength(1)
      expect(glyphs[0]!.parentElement).toBe(within(r).getByText(text))
    }
    expect(within(first).getByText('Mock')).not.toHaveClass('sr-only')
    expect(within(second).getByText('codex-large')).toBeInTheDocument()
    expect(within(second).getByText('Codex')).toHaveClass('sr-only')
    await user.click(toggle)
    expect(second.querySelector('[data-agent-glyph="codex"]')).toBeInTheDocument()
  })

  it('pulses only the title while starting, running or working in the background, without a leading dot', () => {
    params.session = 'current'
    usePrefs.setState({ sidebarDetails: true, sidebarActiveOnly: true })
    mount([
      row({ id: 'start', title: 'Launch', status: 'starting' }),
      row({ id: 'run', title: 'Work', status: 'running', settings: { model: 'mock-large' }, worktree: worktree() }),
      row({ id: 'bg', title: 'Background task', background_tasks: 1 }),
      row({ id: 'current', title: 'Selected' }),
      row({ id: 'new', title: 'New output', last_seq: 3, read_seq: 1 }),
    ])
    for (const r of screen.getAllByTestId('sidebar-session')) expect(r.querySelector('[data-shape="dot"]')).toBeNull()
    for (const title of ['Launch', 'Work', 'Background task']) expect(screen.getByText(title)).toHaveClass('session-title-pulse')
    for (const title of ['Selected', 'New output', 'mock-large · anycon/fix-login']) expect(screen.getByText(title).closest('.session-title-pulse')).toBeNull()
    expect(within(rowOf('New output')).getByTestId('unread-dot')).toBeInTheDocument()
    expect(rowOf('Work')).toHaveAccessibleName(/Running/)
  })

  it('preserves distinct status icons for non-working states and queued sessions', () => {
    mount([
      row({ id: 'queue', title: 'Next', status: 'queued' }),
      row({ id: 'wait', title: 'Approve', status: 'waiting_permission', pending_permissions: 1 }),
      row({ id: 'stop', title: 'Stopped', status: 'interrupted' }),
      row({ id: 'fail', title: 'Failed', status: 'error' }),
      row({ id: 'end', title: 'Finished', status: 'ended' }),
    ])
    for (const [title, shape] of Object.entries({ Next: 'clock', Approve: 'alert', Stopped: 'pause', Failed: 'x', Finished: 'ring' })) {
      expect(rowOf(title).querySelector('[data-shape]')).toHaveAttribute('data-shape', shape)
      expect(screen.getByText(title)).not.toHaveClass('session-title-pulse')
    }
  })

  it('ends with the compact time; the full date and time is in the tooltip; screen readers hear title, status, time', () => {
    mount([row({ id: 'a', title: 'First' })])
    const r = rowOf('First')
    const time = within(r).getByTestId('sidebar-session-time')
    expect(time).toHaveTextContent('5m')
    expect(time).toHaveAttribute('title', expect.stringContaining('2026'))
    expect(time).toHaveAttribute('aria-hidden')
    const text = r.textContent ?? ''
    expect(text.indexOf('First')).toBeLessThan(text.indexOf('Idle'))
    expect(text.indexOf('Idle')).toBeLessThan(text.indexOf('5 min. ago'))
  })

  it('marks at the end (follow-up flag, unread dot, pending count) take the place of the time', () => {
    mount([
      row({ id: 'a', title: 'Flagged', follow_up: true }),
      row({ id: 'b', title: 'Unread', last_seq: 9, read_seq: 2 }),
      row({ id: 'c', title: 'Two requests', pending_permissions: 2, status: 'waiting_permission' }),
      row({ id: 'd', title: 'Plain' }),
    ])
    for (const title of ['Flagged', 'Unread', 'Two requests']) {
      const r = rowOf(title)
      expect(within(r).queryByTestId('sidebar-session-time')).toBeNull()
      // 读屏照样听得到时间
      expect(r).toHaveTextContent('5 min. ago')
    }
    expect(within(rowOf('Plain')).getByTestId('sidebar-session-time')).toBeInTheDocument()
  })
})

describe('sidebar view controls', () => {
  it('has two named filter icons, arrow key selection and an independent details toggle', async () => {
    const user = userEvent.setup()
    mount([row({ title: 'Task' })])
    const filters = within(screen.getByRole('radiogroup', { name: 'Filter sessions' }))
    const all = filters.getByRole('radio', { name: 'All', checked: true })
    const active = filters.getByRole('radio', { name: 'Active', checked: false })
    for (const option of [all, active]) {
      expect(option).toHaveTextContent(/^$/)
      expect(option.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
      expect(option).toHaveAttribute('title', expect.stringContaining(option.getAttribute('aria-label')!))
    }
    await user.click(all)
    // Radix 在方向键按住期间把选择跟随焦点移到下一项。
    await user.keyboard('{ArrowRight>}')
    await waitFor(() => expect(active).toBeChecked())
    await user.keyboard('{/ArrowRight}')
    await user.click(active)
    await user.click(screen.getByRole('button', { name: 'Show model and branch' }))
    expect(active).toBeChecked()
    expect(usePrefs.getState()).toMatchObject({ sidebarActiveOnly: true, sidebarDetails: true })
  })

  it('shows each active session once, including sub-sessions and to-dos, with history available in place', async () => {
    const user = userEvent.setup()
    usePrefs.setState({ sidebarRecent: true })
    params.session = 'current'
    mount([
      row({ id: 'busy', title: 'Busy', status: 'running' }),
      row({ id: 'idle', title: 'Quiet' }),
      row({ id: 'child', title: 'Child', origin_session: 'idle', background_tasks: 1 }),
      row({ id: 'todo', title: 'Approval', todo_id: 'todo1', pending_permissions: 1 }),
      row({ id: 'unread', title: 'Unread', last_seq: 3, read_seq: 2 }),
      row({ id: 'current', title: 'Current', updated_at_ms: 1 }),
      row({ id: 'other', title: 'Older', project: 'docs' }),
      row({ id: 'scratch', title: 'Temporary', project: null, status: 'queued' }),
      row({ id: 'archived', title: 'Archived', archived: true, status: 'running' }),
    ])
    expect(screen.getByTestId('sidebar-recent')).toBeInTheDocument()
    await user.click(screen.getByRole('radio', { name: 'Active' }))
    expect(screen.queryByTestId('sidebar-recent')).toBeNull()
    expect(screen.getAllByTestId('sidebar-session')).toHaveLength(6)
    for (const title of ['Busy', 'Child', 'Approval', 'Unread', 'Current', 'Temporary']) expect(screen.getByText(title)).toBeInTheDocument()
    expect(rowOf('Current')).toHaveAttribute('aria-current', 'page')
    expect(screen.queryByText('Quiet')).toBeNull()
    expect(screen.queryByText('docs')).toBeNull()
    const others = screen.getByRole('button', { name: 'Other sessions (1)' })
    await user.click(others)
    expect(screen.getByText('Quiet')).toBeInTheDocument()
    await user.click(others)
    expect(screen.queryByText('Quiet')).toBeNull()
    await user.click(screen.getByRole('button', { name: 'Other projects (1)' }))
    expect(screen.getByText('Older')).toBeInTheDocument()
    await user.click(screen.getByRole('radio', { name: 'All' }))
    expect(screen.getByTestId('sidebar-recent')).toBeInTheDocument()
    expect(screen.getByTestId('sidebar-todo-fold')).toBeInTheDocument()
    expect(screen.getByTestId('sidebar-children-fold')).toBeInTheDocument()
  })

  it('keeps the current session in an otherwise quiet project and lets the user reopen temporary sessions', async () => {
    params.session = 'current'
    usePrefs.setState({ sidebarActiveOnly: true })
    mount([row({ id: 'current', title: 'Current' }), row({ id: 'temp', title: 'Scratch', project: null })])
    expect(screen.getByRole('link', { current: 'page' })).toHaveTextContent('Current')
    expect(screen.queryByText('Scratch')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Other sessions (1)' }))
    expect(screen.getByText('Scratch')).toBeInTheDocument()
  })

  it('folds recurring runs and unread reports in Active without hiding approvals or the current session', async () => {
    const user = userEvent.setup()
    params.session = 'open'
    usePrefs.setState({ sidebarActiveOnly: true })
    useTodos.getState().setCache(NODE, [
      todoItem({ id: 'daily', source: { kind: 'repeat', todo_id: 'template' } }),
      todoItem({ id: 'manual' }),
    ])
    mount([
      row({ id: 'running', title: 'Scheduled check', todo_id: 'daily', status: 'running' }),
      row({ id: 'report', title: 'Unseen report', todo_id: 'daily', last_seq: 3, read_seq: 1 }),
      row({ id: 'open', title: 'Inspecting', todo_id: 'daily' }),
      row({ id: 'ask', title: 'Permission', todo_id: 'daily', status: 'waiting_permission', pending_permissions: 1 }),
      row({ id: 'human', title: 'Manual check', todo_id: 'manual', status: 'running' }),
    ])
    expect(screen.queryByText('Scheduled check')).toBeNull()
    expect(screen.queryByText('Unseen report')).toBeNull()
    for (const title of ['Inspecting', 'Permission', 'Manual check']) expect(screen.getByText(title)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Other sessions (2)' }))
    expect(screen.getByText('Scheduled check')).toHaveClass('session-title-pulse')
    expect(within(rowOf('Unseen report')).getByTestId('unread-dot')).toBeInTheDocument()
  })

  it('moves a project to Other projects once its only active session is known to come from a recurring to-do', async () => {
    usePrefs.setState({ sidebarActiveOnly: true, sidebarFoldTodo: true })
    mount([row({ title: 'Review', todo_id: 'check', background_tasks: 1 })])
    expect(screen.getByText('Review')).toBeInTheDocument()
    act(() => useTodos.getState().mergeItems(NODE, [todoItem({ id: 'check', source: { kind: 'repeat', todo_id: 'template' } })]))
    expect(screen.queryByText('app')).toBeNull()
    expect(screen.getByRole('button', { name: 'Other projects (2)' })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('radio', { name: 'All' }))
    await userEvent.click(screen.getByTestId('sidebar-todo-fold-toggle'))
    expect(screen.getByText('Review')).toBeInTheDocument()
  })

  it('shows the project name without an initial and keeps marks when toggling model and branch', async () => {
    const user = userEvent.setup()
    mount([row({ title: 'Task', settings: { model: 'mock-large' }, worktree: worktree(), follow_up: true })])
    const projectLink = screen.getByRole('link', { name: 'app' })
    expect(projectLink).toHaveTextContent(/^app$/)
    const toggle = screen.getByRole('button', { name: 'Show model and branch' })
    expect(toggle).toHaveAttribute('aria-pressed', 'false')
    expect(rowOf('Task')).not.toHaveTextContent('mock-large')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-pressed', 'true')
    expect(rowOf('Task')).toHaveTextContent('mock-large · anycon/fix-login')
    expect(screen.getByTestId('sidebar-follow-up-flag')).toBeInTheDocument()
    await user.click(toggle)
    expect(rowOf('Task')).not.toHaveTextContent('mock-large')
  })
})
