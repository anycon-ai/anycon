// 会话页顶部「由 <父会话> 创建」（`origin_session`，spec/web.md § 4.6）。
import { render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetDb } from '@/db'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { mockAgent, nodeEntry, nodeInfo, project, summary } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'

const h = vi.hoisted(() => ({ navigate: vi.fn() }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), h.navigate, { node: 'bbbbbbbb', session: 'sess_a' }))
vi.mock('@/features/preview/availability', async (orig) => ({ ...(await orig<object>()), usePreviewTemplate: () => null }))
vi.mock('@/features/session/actions', async (orig) => ({
  ...(await orig<object>()),
  openSession: vi.fn(async () => {}),
  closeSession: vi.fn(async () => {}),
}))

import { SessionPage } from './SessionPage'

const NODE = 'b'.repeat(32)
const SID = 'sess_a'

function seed({ parent, synced = true }: { parent?: { title: string; node_id?: string }; synced?: boolean } = {}): void {
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent()], projects: [project({ name: 'app' })], info: nodeInfo(), synced }) },
    order: [NODE],
    loaded: true,
  })
  useSessions.setState({
    list: {
      [SID]: { ...summary({ id: SID, project: 'app', origin_session: 'sess_parent' }), node_id: NODE, cached_seq: 0 },
      ...(parent ? { sess_parent: { ...summary({ id: 'sess_parent', title: parent.title }), node_id: parent.node_id ?? NODE, cached_seq: 0 } } : {}),
    },
    pending: {},
    open: {},
  })
  useSessions.getState().openStart(NODE, SID, [])
  useSessions.getState().openPatch(SID, { phase: 'ready' })
}

beforeEach(async () => {
  await resetDb()
  setRpc(new FakeRpc())
})
afterEach(() => setRpc(null))

describe('session page: created by another session', () => {
  it('links to the parent session', () => {
    seed({ parent: { title: 'Plan the <release>' } })
    render(<SessionPage sessionId={SID} />)
    const line = screen.getByTestId('session-origin')
    expect(line).toHaveTextContent('Created by Plan the <release>')
    expect(within(line).getByRole('link', { name: 'Plan the <release>' })).toHaveAttribute('href', '/n/bbbbbbbb/s/sess_parent')
  })

  it.each([undefined, { title: 'on another node', node_id: 'c'.repeat(32) }])('says the parent is gone, without a link (%s)', (parent) => {
    seed({ parent })
    render(<SessionPage sessionId={SID} />)
    const line = screen.getByTestId('session-origin')
    expect(line).toHaveTextContent('The session that created this one no longer exists')
    expect(within(line).queryByRole('link')).toBeNull()
  })

  it('says nothing until the session list has been synced', () => {
    seed({ synced: false })
    render(<SessionPage sessionId={SID} />)
    expect(screen.queryByTestId('session-origin')).toBeNull()
  })
})
