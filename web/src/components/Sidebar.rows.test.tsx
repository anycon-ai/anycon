// 左栏的会话行：`状态 · [agent] · 标题 ……… 标记 / 时间`（web/DESIGN.md「组件约定」左栏的行）。
// agent 图形只在左栏里出现了两种以上 agent 时画；行尾有标记时时间让位（只给读屏）。
import type { ReactNode } from 'react'
import { render, screen, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import { mockAgent, nodeEntry, project, resetSeq, summary } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))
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
  vi.useFakeTimers({ toFake: ['Date'] })
  vi.setSystemTime(NOW)
  await i18n.changeLanguage('en')
  usePrefs.setState({ sidebarOpen: true, sidebarNodes: null, sidebarRecent: false })
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent(), mockAgent({ id: 'codex', label: 'Codex' })], projects: [project({ name: 'app' })] }) },
    order: [NODE],
    loaded: true,
  })
})
afterEach(() => vi.useRealTimers())

describe('sidebar session rows', () => {
  it('with one agent in the list there is no agent glyph on any row', () => {
    mount([row({ id: 'a', title: 'First' }), row({ id: 'b', title: 'Second' })])
    for (const r of screen.getAllByTestId('sidebar-session')) expect(r.querySelector('[data-agent-glyph]')).toBeNull()
  })

  it('with two agents every row draws its agent glyph after the status, and names the agent for screen readers', () => {
    mount([row({ id: 'a', title: 'First', agent: 'mock' }), row({ id: 'b', title: 'Second', agent: 'codex' })])
    const first = rowOf('First')
    const second = rowOf('Second')
    expect(first.querySelector('[data-agent-glyph="mock"]')).not.toBeNull()
    expect(second.querySelector('[data-agent-glyph="codex"]')).toHaveTextContent('Cx')
    expect(second.querySelector('[data-agent-glyph]')).toHaveAttribute('aria-hidden')
    expect(within(second).getByText('Codex')).toHaveClass('sr-only')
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
