// 会话分叉入口、工作位置和按来源水位读取的只读历史。
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { SessionStatus, SessionSummary } from '@/protocol'
import { resetDb } from '@/db'
import { useGit } from '@/stores/git'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { ev, gitProject, gitStatus, mockAgent, nodeEntry, nodeInfo, summary, worktree } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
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
const SOURCE = 'sess_source'
let rpc: FakeRpc

function seed(over: Partial<SessionSummary> = {}, support = true): void {
  const info = nodeInfo()
  const agent = mockAgent()
  if (!agent.capabilities) throw new Error('missing mock agent capabilities')
  useNodes.setState({
    byId: {
      [NODE]: nodeEntry({
        id: NODE,
        agents: [{ ...agent, capabilities: { ...agent.capabilities, fork: support } }],
        projects: [gitProject('app', { branch: 'main' })],
        info: { ...info, capabilities: { ...info.capabilities, session_fork: true } },
      }),
    },
    order: [NODE],
    loaded: true,
  })
  useSessions.setState({
    list: { [SID]: { ...summary({ id: SID, project: 'app', ...over }), node_id: NODE, cached_seq: 0 } },
    pending: {},
    open: {},
  })
  useSessions.getState().openStart(NODE, SID, [])
  useSessions.getState().openPatch(SID, { phase: 'ready' })
}

beforeEach(async () => {
  await resetDb()
  rpc = new FakeRpc()
  rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: 2 })
  rpc.handlers['workspace.branches'] = () => ({ default_base: 'main', local: ['main'], remote: [] })
  h.navigate.mockReset()
  setRpc(rpc)
  useGit.setState({ bySession: {} })
})
afterEach(() => setRpc(null))

describe('session fork', () => {
  it('uses the source workspace by default, warns about changes, and sends the optional prompt', async () => {
    seed({ worktree: worktree({ branch: 'anycon/source' }) })
    rpc.handlers['session.fork'] = () => summary({ id: 'sess_child', forked_from: { session_id: SID, seq: 12 } })
    render(<SessionPage sessionId={SID} />)
    const user = userEvent.setup()
    await user.click(screen.getByTestId('session-more'))
    await user.click(screen.getByTestId('menu-session-fork'))
    const dialog = screen.getByRole('dialog')
    expect(await within(dialog).findByText('Uncommitted changes will not be carried over.')).toBeInTheDocument()
    expect(await within(dialog).findByRole('option', { name: 'Source branch (anycon/source)' })).toBeInTheDocument()
    await user.type(within(dialog).getByLabelText('First message (optional)'), 'Take the other approach')
    await user.click(within(dialog).getByRole('button', { name: 'Fork session' }))
    await waitFor(() => expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node/s/$session', params: { node: 'bbbbbbbb', session: 'sess_child' } }))
    expect(rpc.calls.find((c) => c.method === 'session.fork')?.params).toEqual({
      session_id: SID,
      prompt: 'Take the other approach',
      message_id: expect.any(String),
      workspace: undefined,
    })
  })

  it.each([
    { status: 'idle' as SessionStatus, support: false, hint: 'This agent does not support forking.' },
    { status: 'queued' as SessionStatus, support: true, hint: 'Wait for the source session to finish its current and queued messages.' },
  ])('explains why the menu item is disabled', async ({ status, support, hint }) => {
    seed({ status }, support)
    render(<SessionPage sessionId={SID} />)
    await userEvent.setup().click(screen.getByTestId('session-more'))
    const item = screen.getByTestId('menu-session-fork')
    expect(item).toHaveAttribute('aria-disabled', 'true')
    expect(item).toHaveTextContent(hint)
  })

  it('loads the source transcript on demand up to the inclusive boundary', async () => {
    seed({ forked_from: { session_id: SOURCE, seq: 4 } })
    rpc.handlers['session.get'] = () => summary({ id: SOURCE, title: 'Source title' })
    rpc.handlers['session.history'] = () => ({
      has_more: false,
      events: [
        ev({ type: 'text_delta', text: 'At the fork point' }, { seq: 4, session_id: SOURCE }),
        ev({ type: 'text_delta', text: 'Later in the source' }, { seq: 5, session_id: SOURCE }),
      ],
    })
    render(<SessionPage sessionId={SID} />)
    expect(await screen.findByRole('link', { name: 'Source title' })).toHaveAttribute('href', '/n/bbbbbbbb/s/sess_source')
    expect(rpc.methods()).not.toContain('session.history')
    await userEvent.setup().click(screen.getByTestId('fork-history-toggle'))
    const history = screen.getByTestId('fork-history')
    expect(await within(history).findByText('At the fork point')).toBeInTheDocument()
    expect(within(history).queryByText('Later in the source')).toBeNull()
    expect(rpc.calls.find((c) => c.method === 'session.history')?.params).toMatchObject({ session_id: SOURCE, before_seq: 5 })
    expect(rpc.methods()).not.toContain('session.watch')
  })

  it('shows that the source has been deleted', async () => {
    seed({ forked_from: { session_id: SOURCE, seq: 4 } })
    rpc.handlers['session.get'] = () => { throw rpcError('not_found') }
    render(<SessionPage sessionId={SID} />)
    expect(await screen.findByText('Source session deleted')).toBeInTheDocument()
    expect(screen.queryByTestId('fork-history-toggle')).toBeNull()
  })
})
