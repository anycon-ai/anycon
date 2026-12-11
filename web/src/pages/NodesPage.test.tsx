// `/nodes`（web.md § 4.4.1）：所有配对的节点，不跟左栏的过滤器走，每台都能进节点首页和节点设置；未解锁、已移除的节点另列。
import { act, render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { ApiDevice } from '@/api/types'
import type { NodeInfo } from '@/protocol'
import { nodeEntry, project, summary } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
const devices = vi.hoisted(() => ({ data: undefined as ApiDevice[] | undefined, dataUpdatedAt: 0 }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, {}, { pathname: '/nodes' }))
vi.mock('@/api/queries', () => ({ useDevices: () => devices }))

import { NodesPage } from './NodesPage'

const A = 'a'.repeat(32)
const B = 'b'.repeat(32)
const C = 'c'.repeat(32)
const info = (over: Partial<NodeInfo> = {}): NodeInfo => ({ platform: 'macos-aarch64', version: '0.4.9', capabilities: {}, ...over }) as unknown as NodeInfo
const daemon = (id: string, name: string): ApiDevice => ({ id, name, kind: 'daemon', platform: 'linux-x86_64', created_at_ms: 1, online: true, paired_with: [] })
const row = (node: string, over: Parameters<typeof summary>[0]): SessionItem => ({ ...summary(over), node_id: node, cached_seq: 0 })

beforeEach(() => {
  navigate.mockReset()
  devices.data = undefined
  devices.dataUpdatedAt = 0
  usePrefs.setState({ sidebarNodes: null, sidebarSpace: null })
  useNodes.setState({
    byId: {
      [A]: nodeEntry({ id: A, name: 'M4', info: info(), projects: [project({ name: 'app' }), project({ name: 'web' })] }),
      [B]: nodeEntry({ id: B, name: 'muhaha', conn: 'peer_offline', info: info({ platform: 'linux-x86_64' }) }),
    },
    order: [A, B],
    loaded: true,
  })
  useSessions.setState({ list: {}, pending: {}, open: {} })
})

describe('the node list', () => {
  it('lists every paired node even when the sidebar filter has only one ticked, with links to its home and its settings', () => {
    usePrefs.setState({ sidebarNodes: [A] })
    render(<NodesPage />)
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Nodes')
    const rows = screen.getAllByTestId('nodes-row')
    expect(rows.map((r) => r.getAttribute('data-node'))).toEqual([A, B])
    const muhaha = rows[1]!
    expect(within(muhaha).getByTestId('nodes-home')).toHaveAttribute('href', '/n/bbbbbbbb')
    const settings = within(muhaha).getByTestId('nodes-settings')
    expect(settings).toHaveAttribute('href', '/n/bbbbbbbb/settings')
    expect(settings).toHaveAccessibleName('Settings for muhaha')
  })

  it('shows connection state, OS and daemon version, and falls back to platform for older nodes', () => {
    useNodes.getState().patch(A, { info: info({ os: { name: 'macOS 27.2', arch: 'aarch64' } }) })
    useSessions.setState({ list: { s1: row(A, { id: 's1' }), s2: row(A, { id: 's2', archived: true }) } })
    render(<NodesPage />)
    const [m4, muhaha] = screen.getAllByTestId('nodes-row')
    expect(m4).toHaveTextContent('Online · macOS 27.2, aarch64 · v0.4.9 · 2 projects · 1 session')
    // 没有项目、没有会话的节点：左栏里看不到它，这里照样列出来
    expect(muhaha).toHaveTextContent('Offline · linux-x86_64 · v0.4.9 · 0 projects · 0 sessions')
  })

  it('leaves out the project count on a node that does not manage a workspace', () => {
    useNodes.getState().patch(B, { info: info({ capabilities: { workspace: false } as NodeInfo['capabilities'] }) })
    render(<NodesPage />)
    expect(screen.getAllByTestId('nodes-row')[1]).not.toHaveTextContent('projects')
  })

  it('lists the account’s nodes this browser has not unlocked, and the ones removed from the account, in their own groups', () => {
    useNodes.setState((s) => ({ byId: { ...s.byId, [C]: nodeEntry({ id: C, name: 'Win11', pairedAt: 1 }) }, order: [...s.order, C] }))
    devices.data = [daemon(A, 'M4'), daemon(B, 'muhaha'), daemon('d'.repeat(32), 'YahahaMBP')]
    devices.dataUpdatedAt = 10
    render(<NodesPage />)
    expect(screen.getAllByTestId('nodes-row').map((r) => r.getAttribute('data-node'))).toEqual([A, B])
    const locked = screen.getByTestId('nodes-locked-row')
    expect(locked).toHaveTextContent('YahahaMBP')
    expect(locked).toHaveAttribute('href', '/unlock/dddddddd')
    const removed = screen.getByTestId('nodes-removed-row')
    expect(removed).toHaveTextContent('Win11')
    expect(removed).toHaveAttribute('href', '/n/cccccccc')
  })

  it('has “Pair another node”', () => {
    render(<NodesPage />)
    expect(screen.getByTestId('nodes-pair')).toHaveAttribute('href', '/pair')
  })

  it('says so when this browser has no paired node', () => {
    useNodes.setState({ byId: {}, order: [], loaded: true })
    render(<NodesPage />)
    expect(screen.queryByTestId('nodes-paired')).toBeNull()
    expect(screen.getByText('No node paired yet.')).toBeInTheDocument()
  })
})

it('shows the indicator only on nodes whose active route is direct', () => {
  useNodes.getState().setConn(A, 'ready', true, true)
  useNodes.getState().setConn(B, 'ready', false, true)
  render(<NodesPage />)
  const [first, second] = screen.getAllByTestId('nodes-row')
  const online = within(first!).getByTestId('node-status-dot')
  expect(online).toHaveClass('bg-success')
  expect(within(first!).getByTestId('direct-indicator').previousElementSibling).toBe(online)
  expect(within(second!).queryByTestId('direct-indicator')).toBeNull()
  act(() => useNodes.getState().setConn(A, 'ready', false, true))
  expect(screen.queryByTestId('direct-indicator')).toBeNull()
})
