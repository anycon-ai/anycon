// 手机抽屉里的左栏（spec/web.md § 3.3，ADR-88）：没有 Logo 行，关闭按钮在节点过滤那一排，导航和会话树一起滚，Twin 入口和账号合成一行；
// 桌面左栏的排法不变。收起的项目记在这个浏览器里，抽屉重新打开时还是收起的。
import type { ReactNode } from 'react'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { NodeInfo } from '@/protocol'
import { mockAgent, nodeEntry, project, resetSeq, summary } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useHub } from '@/stores/hub'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'
import { Drawer } from '@/ui/Overlay'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => {
  const m = mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' })
  return { ...m, useRouterState: (o?: { select?: (s: unknown) => unknown }) => (o?.select ? o.select({ location: { pathname: '/' } }) : null) }
})
vi.mock('@/api/queries', () => ({ useMe: () => ({ data: { id: 'acc', display_name: 'Robin', is_admin: false } }), useDevices: () => ({ data: undefined }), logout: vi.fn() }))

import { Sidebar } from './Sidebar'

const NODE = 'n'.repeat(32)
const wrap = (ui: ReactNode) => render(<QueryClientProvider client={new QueryClient()}>{ui}</QueryClientProvider>)
const row = (over: Parameters<typeof summary>[0]): SessionItem => ({ ...summary({ project: 'app', ...over }), node_id: NODE, cached_seq: 0 })
const setCaps = (caps: Record<string, boolean>): void =>
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'alpha', agents: [mockAgent()], projects: [project({ name: 'app' })], info: { capabilities: caps } as unknown as NodeInfo }) }, order: [NODE], loaded: true })
const onClose = vi.fn()
const openDrawer = () =>
  wrap(
    <Drawer side="left" open onOpenChange={onClose} title="Menu" ownClose>
      <Sidebar drawer nodeId={NODE} onNavigate={() => {}} onSearch={() => {}} />
    </Drawer>,
  )

beforeEach(() => {
  resetSeq()
  onClose.mockReset()
  usePrefs.setState({ sidebarOpen: true, sidebarNodes: null, sidebarRecent: true, sidebarCollapsed: [] })
  useHub.setState((s) => ({ snapshot: { ...s.snapshot, deviceName: 'Safari · iOS' } }))
  setCaps({ todo: true, twin: true, rules: true })
  useSessions.setState({ list: { a: row({ id: 'a', title: 'first' }) }, pending: {}, open: {} })
})

describe('the sidebar in the phone drawer', () => {
  it('has no Logo row: the only close button sits in the node filter row and closes the drawer', async () => {
    openDrawer()
    expect(screen.queryAllByRole('link').some((a) => a.getAttribute('href') === '/')).toBe(false)
    const close = screen.getAllByRole('button', { name: 'Close' })
    expect(close).toHaveLength(1)
    expect(screen.getByTestId('node-switcher').parentElement?.parentElement).toContainElement(close[0]!)
    await userEvent.click(close[0]!)
    expect(onClose).toHaveBeenCalledWith(false)
  })

  it('scrolls Inbox, To-dos and the sessions together, in that order; the filter row and the last row stay put', () => {
    openDrawer()
    const scroll = screen.getByTestId('sidebar-scroll')
    expect(scroll).toHaveClass('overflow-y-auto', 'scroll-thin')
    const nav = within(scroll).getByTestId('sidebar-nav')
    const tree = within(scroll).getByRole('navigation', { name: 'Sessions' })
    expect(nav.compareDocumentPosition(tree) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    // 会话树自己不再滚：一个抽屉里只有一个滚动区
    expect(tree).not.toHaveClass('overflow-y-auto')
    expect(scroll).not.toContainElement(screen.getByTestId('node-switcher'))
    expect(scroll).not.toContainElement(screen.getByTestId('sidebar-twin'))
    expect(scroll).not.toContainElement(screen.getByTestId('account-menu'))
  })

  it('puts the Twin entry and the account in one row; the name and the device move to the top of the menu', async () => {
    openDrawer()
    const bar = screen.getByTestId('sidebar-twin-bar')
    expect(within(bar).getByTestId('sidebar-twin')).toHaveAttribute('href', '/twin')
    const account = within(bar).getByTestId('account-menu')
    expect(account).toHaveAccessibleName('Account menu, Robin')
    expect(bar).not.toHaveTextContent('Robin')
    await userEvent.click(account)
    const menu = await screen.findByRole('menu')
    expect(menu).toHaveTextContent('Robin')
    expect(menu).toHaveTextContent('Safari · iOS')
    expect(within(menu).getByTestId('logout')).toBeInTheDocument()
  })

  it('keeps the full account row when no node supports the twin, rules or flows', () => {
    setCaps({ todo: true })
    openDrawer()
    expect(screen.queryByTestId('sidebar-twin')).toBeNull()
    expect(screen.getByTestId('account-menu')).toHaveTextContent('Robin')
  })
})

it('the desktop sidebar keeps the Logo, its own scrolling session tree and the full account row', () => {
  wrap(<Sidebar nodeId={NODE} />)
  expect(screen.getAllByRole('link').some((a) => a.getAttribute('href') === '/')).toBe(true)
  expect(screen.queryByTestId('sidebar-scroll')).toBeNull()
  expect(screen.getByRole('navigation', { name: 'Sessions' })).toHaveClass('overflow-y-auto', 'scroll-thin')
  expect(screen.getByTestId('sidebar-twin-bar')).not.toContainElement(screen.getByTestId('account-menu'))
  expect(screen.getByTestId('account-menu')).toHaveTextContent('Robin')
})

describe('collapsed projects are remembered', () => {
  it('stays collapsed when the drawer is closed and opened again, and is saved with the preferences', async () => {
    const first = openDrawer()
    expect(screen.getByText('first')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Collapse', expanded: true }))
    expect(screen.queryByText('first')).toBeNull()
    first.unmount()
    openDrawer()
    expect(screen.queryByText('first')).toBeNull()
    const saved = JSON.parse(localStorage.getItem('anycon.prefs')!) as { state: { sidebarCollapsed: string[] } }
    expect(saved.state.sidebarCollapsed).toEqual([`${NODE}:app`])
    await userEvent.click(screen.getByRole('button', { name: 'Expand', expanded: false }))
    expect(screen.getByText('first')).toBeInTheDocument()
    expect(usePrefs.getState().sidebarCollapsed).toEqual([])
  })

  it('a project of the same name on another node stays open', async () => {
    const other = 'o'.repeat(32)
    useNodes.setState((s) => ({ byId: { ...s.byId, [other]: nodeEntry({ id: other, name: 'beta', projects: [project({ name: 'app' })] }) }, order: [NODE, other] }))
    useSessions.setState({ list: { a: row({ id: 'a', title: 'first' }), b: { ...row({ id: 'b', title: 'second' }), node_id: other } } })
    usePrefs.setState({ sidebarCollapsed: [`${NODE}:app`] })
    openDrawer()
    expect(screen.queryByText('first')).toBeNull()
    expect(screen.getByText('second')).toBeInTheDocument()
  })
})
