// 左栏：子会话（`origin_session`）挂在父会话那一行下面，默认折叠；Recent 里不单独占行（spec/web.md § 3.1）。
import type { ReactNode } from 'react'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { mockAgent, nodeEntry, project, resetSeq, summary } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
const params = vi.hoisted((): Record<string, string> => ({}))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, params))
vi.mock('@/api/queries', () => ({ useMe: () => ({ data: undefined }), useDevices: () => ({ data: undefined }), logout: vi.fn() }))

import { Sidebar } from './Sidebar'

const NODE = 'n'.repeat(32)
const wrap = (ui: ReactNode) => render(<QueryClientProvider client={new QueryClient()}>{ui}</QueryClientProvider>)
const row = (over: Parameters<typeof summary>[0]): SessionItem => ({ ...summary({ project: 'app', title: over?.id, ...over }), node_id: NODE, cached_seq: 0 })
const seed = (...items: SessionItem[]): void => useSessions.setState({ list: Object.fromEntries(items.map((i) => [i.id, i])), pending: {}, open: {} })
/** 页面上会话链接的目标，按出现顺序。 */
const sessionLinks = (root: ParentNode = document): string[] => [...root.querySelectorAll('a[href*="/s/"]')].map((a) => a.getAttribute('href')!.split('/s/')[1]!)

beforeEach(() => {
  resetSeq()
  delete params.session
  params.node = 'nnnnnnnn'
  usePrefs.setState({ sidebarOpen: true, sidebarNodes: null, sidebarRecent: false, sidebarFoldTodo: true })
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent()], projects: [project({ name: 'app' }), project({ name: 'web' })] }) }, order: [NODE], loaded: true })
})

describe('sidebar: sessions created by another session', () => {
  it('fold under the parent row, newest first, grandchildren included, and open on click', async () => {
    const user = userEvent.setup()
    seed(
      row({ id: 'parent', updated_at_ms: 10 }),
      row({ id: 'older', origin_session: 'parent', updated_at_ms: 20 }),
      row({ id: 'grandchild', origin_session: 'older', updated_at_ms: 30 }),
    )
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks()).toEqual(['parent'])
    const fold = screen.getByTestId('sidebar-children-fold')
    expect(fold).toHaveAttribute('data-count', '2')
    const toggle = within(fold).getByTestId('sidebar-children-fold-toggle')
    expect(toggle).toHaveTextContent('2 sub-sessions')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(within(toggle).queryByRole('img')).toBeNull()
    await user.click(toggle)
    expect(sessionLinks()).toEqual(['parent', 'grandchild', 'older'])
    await user.click(toggle)
    expect(sessionLinks()).toEqual(['parent'])
  })

  it('say when a sub-session is working or waiting for approval', () => {
    seed(row({ id: 'parent' }), row({ id: 'busy', origin_session: 'parent', background_tasks: 1 }), row({ id: 'asks', origin_session: 'parent', status: 'waiting_permission', pending_permissions: 2 }))
    wrap(<Sidebar nodeId={NODE} />)
    const toggle = screen.getByTestId('sidebar-children-fold-toggle')
    expect(within(toggle).getByRole('img', { name: 'Running' })).toBeInTheDocument()
    expect(toggle).toHaveTextContent('2 sub-sessions2')
  })

  it('open by themselves when the current session is one of them', () => {
    params.session = 'child'
    seed(row({ id: 'parent' }), row({ id: 'child', origin_session: 'parent' }))
    wrap(<Sidebar nodeId={NODE} />)
    expect(screen.getByTestId('sidebar-children-fold-toggle')).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByRole('link', { current: 'page' })).toHaveTextContent('child')
  })

  it('do not hang under a parent of another project, or an archived, deleted or temporary one', () => {
    seed(
      row({ id: 'elsewhere', project: 'web' }),
      row({ id: 'a', origin_session: 'elsewhere' }),
      row({ id: 'filed', archived: true }),
      row({ id: 'b', origin_session: 'filed' }),
      row({ id: 'c', origin_session: 'sess_deleted' }),
      row({ id: 'scratch', project: undefined }),
      row({ id: 'd', origin_session: 'scratch' }),
    )
    wrap(<Sidebar nodeId={NODE} />)
    expect(screen.queryByTestId('sidebar-children-fold')).toBeNull()
    expect(sessionLinks().sort()).toEqual(['a', 'b', 'c', 'd', 'elsewhere', 'scratch'])
  })

  it('also fold among temporary sessions', () => {
    seed(row({ id: 'scratch', project: undefined }), row({ id: 'child', project: undefined, origin_session: 'scratch' }))
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks()).toEqual(['scratch'])
    expect(screen.getByTestId('sidebar-children-fold')).toHaveAttribute('data-count', '1')
  })

  it('only top-level rows count against the per-project limit, and the current sub-session’s parent is always listed', () => {
    const parents = Array.from({ length: 6 }, (_, i) => row({ id: `p${i}`, updated_at_ms: 100 - i }))
    seed(...parents, row({ id: 'child', origin_session: 'p5', updated_at_ms: 1 }), row({ id: 'other', origin_session: 'p0', updated_at_ms: 1 }))
    const first = wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks()).toEqual(['p0', 'p1', 'p2', 'p3', 'p4'])
    expect(screen.getByRole('button', { name: 'Show 1 more' })).toBeInTheDocument()
    first.unmount()
    params.session = 'child'
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks()).toEqual(['p0', 'p1', 'p2', 'p3', 'p4', 'p5', 'child'])
    expect(screen.queryByRole('button', { name: /Show .* more/ })).toBeNull()
  })

  it('follow their parent into “From the to-do list”, whose dot and count include them', async () => {
    const user = userEvent.setup()
    seed(row({ id: 'dispatched', todo_id: 't1' }), row({ id: 'child', origin_session: 'dispatched', status: 'waiting_permission', pending_permissions: 1 }))
    wrap(<Sidebar nodeId={NODE} />)
    const todo = screen.getByTestId('sidebar-todo-fold')
    expect(todo).toHaveAttribute('data-count', '1')
    const toggle = screen.getByTestId('sidebar-todo-fold-toggle')
    expect(within(toggle).getByRole('img', { name: 'Running' })).toBeInTheDocument()
    expect(sessionLinks()).toEqual([])
    await user.click(toggle)
    expect(within(todo).getByTestId('sidebar-children-fold')).toHaveAttribute('data-count', '1')
  })

  it('open the to-do fold too when the current session is a sub-session of a dispatched one', () => {
    params.session = 'child'
    seed(row({ id: 'dispatched', todo_id: 't1' }), row({ id: 'child', origin_session: 'dispatched' }))
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks()).toEqual(['dispatched', 'child'])
  })
})

describe('sidebar Recent with sub-sessions', () => {
  beforeEach(() => usePrefs.setState({ sidebarRecent: true }))
  const recent = () => screen.getByTestId('sidebar-recent')

  it('lists the parent because its sub-sessions are working, and no row for the sub-sessions', () => {
    seed(
      row({ id: 'parent', updated_at_ms: 1 }),
      row({ id: 'one', origin_session: 'parent', status: 'running', updated_at_ms: 30 }),
      row({ id: 'two', origin_session: 'parent', background_tasks: 1 }),
      row({ id: 'done', origin_session: 'parent' }),
      row({ id: 'alone', status: 'running', updated_at_ms: 20 }),
    )
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks(recent())).toEqual(['parent', 'alone'])
    const parent = within(recent()).getByRole('link', { name: /parent/ })
    expect(parent).toHaveAccessibleName(/2 sub-sessions running/)
    expect(within(parent).getByTestId('sidebar-children-running')).toHaveAttribute('title', '2 sub-sessions running')
    expect(within(within(recent()).getByRole('link', { name: /alone/ })).queryByTestId('sidebar-children-running')).toBeNull()
  })

  it('leaves out a parent waiting for approval, and sub-sessions waiting for approval do not bring their parent in', () => {
    seed(
      row({ id: 'asks', status: 'waiting_permission', pending_permissions: 1 }),
      row({ id: 'its child', origin_session: 'asks', status: 'running' }),
      row({ id: 'quiet' }),
      row({ id: 'stuck', origin_session: 'quiet', status: 'waiting_permission', pending_permissions: 1 }),
    )
    wrap(<Sidebar nodeId={NODE} />)
    expect(screen.queryByTestId('sidebar-recent')).toBeNull()
  })

  it('keeps a running sub-session on its own row when its parent is archived', () => {
    seed(row({ id: 'filed', archived: true }), row({ id: 'child', origin_session: 'filed', status: 'running' }))
    wrap(<Sidebar nodeId={NODE} />)
    expect(sessionLinks(recent())).toEqual(['child'])
  })
})
