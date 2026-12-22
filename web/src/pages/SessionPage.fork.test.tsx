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
import { chooseOption, optionsOf } from '@/test/select'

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
  rpc.handlers['session.mark_read'] = () => ({})
  rpc.handlers['workspace.branches'] = () => ({ default_base: 'main', local: ['main'], remote: [] })
  h.navigate.mockReset()
  setRpc(rpc)
  useGit.setState({ bySession: {} })
})
afterEach(() => setRpc(null))

describe('session fork', () => {
  it.each([undefined, 'named-fork'])('leaves the inherited base to the node with branch %s', async (branch) => {
    seed({ worktree: worktree({ branch: 'anycon/source' }) })
    rpc.handlers['session.fork'] = () => summary({ id: 'sess_child', forked_from: { session_id: SID, seq: 12 } })
    render(<SessionPage sessionId={SID} />)
    const user = userEvent.setup()
    await user.click(screen.getByTestId('session-more'))
    await user.click(screen.getByTestId('menu-session-fork'))
    const dialog = screen.getByRole('dialog')
    expect(await within(dialog).findByText('Uncommitted changes will not be carried over.')).toBeInTheDocument()
    // 继承源会话的底，选中的是那一项（值为空）
    await waitFor(() => expect(within(dialog).getByTestId('new-session-base')).toHaveTextContent(/^Source base \(main\)$/))
    expect(within(dialog).getByTestId('new-session-base')).toHaveAttribute('data-value', '')
    if (branch) await user.type(within(dialog).getByLabelText('Branch'), branch)
    await user.type(within(dialog).getByLabelText('First message (optional)'), 'Take the other approach')
    await user.click(within(dialog).getByRole('button', { name: 'Fork session' }))
    await waitFor(() => expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node/s/$session', params: { node: 'bbbbbbbb', session: 'sess_child' } }))
    expect(rpc.calls.find((c) => c.method === 'session.fork')?.params).toEqual({
      session_id: SID,
      prompt: 'Take the other approach',
      message_id: expect.any(String),
      workspace: branch ? { mode: 'worktree', branch } : undefined,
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

  it('explains rejected inherited env and mode and offers to omit them', async () => {
    seed({ settings: { env: { FORK_VAR: 'source' }, mode: 'yolo' } })
    let attempts = 0
    rpc.handlers['session.fork'] = () => {
      attempts += 1
      if (attempts === 1) throw rpcError('invalid_settings', 'env.FORK_VAR', 'This variable is not allowed.')
      if (attempts === 2) throw rpcError('forbidden', 'mode')
      return summary({ id: 'sess_child' })
    }
    render(<SessionPage sessionId={SID} />)
    const user = userEvent.setup()
    await user.click(screen.getByTestId('session-more'))
    await user.click(screen.getByTestId('menu-session-fork'))
    const dialog = within(screen.getByRole('dialog'))
    const fork = dialog.getByRole('button', { name: 'Fork session' })
    await user.click(fork)
    expect(await dialog.findByRole('alert')).toHaveTextContent('Cannot inherit env.FORK_VAR. This variable is not allowed.')
    await user.click(dialog.getByRole('button', { name: 'Omit env' }))
    await user.click(fork)
    expect(await dialog.findByRole('alert')).toHaveTextContent('This node disallows the selected dangerous permission mode.')
    await user.click(dialog.getByRole('button', { name: 'Omit mode' }))
    await user.click(fork)
    await waitFor(() => expect(h.navigate).toHaveBeenCalled())
    expect(rpc.calls.filter((c) => c.method === 'session.fork').map((c) => c.params)).toMatchObject([
      { session_id: SID },
      { session_id: SID, clear: ['env'] },
      { session_id: SID, clear: ['env', 'mode'] },
    ])
  })

  it('offers safe modes when resetting the inherited mode still fails', async () => {
    seed({ settings: { mode: 'yolo' } })
    let attempts = 0
    rpc.handlers['session.fork'] = () => {
      if (++attempts < 3) throw rpcError('forbidden', 'mode')
      return summary({ id: 'sess_child' })
    }
    render(<SessionPage sessionId={SID} />)
    const user = userEvent.setup()
    await user.click(screen.getByTestId('session-more'))
    await user.click(screen.getByTestId('menu-session-fork'))
    const dialog = within(screen.getByRole('dialog'))
    const fork = dialog.getByRole('button', { name: 'Fork session' })
    await user.click(fork)
    await user.click(await dialog.findByRole('button', { name: 'Omit mode' }))
    await user.click(fork)
    const mode = await dialog.findByRole('combobox', { name: 'Choose another permission mode' })
    expect((await optionsOf(user, mode)).map((o) => o.label)).not.toContain('YOLO')
    await chooseOption(user, mode, 'plan')
    await user.click(fork)
    await waitFor(() => expect(h.navigate).toHaveBeenCalled())
    const params = rpc.calls.filter((c) => c.method === 'session.fork').at(-1)?.params
    expect(params).toMatchObject({ session_id: SID, settings: { mode: 'plan' } })
    expect(params).not.toHaveProperty('clear')
  })

  it.each([
    ['peer_offline', 'Connect to this node to fork the session.'],
    ['hub_disconnected', 'This browser cannot reach the hub'],
  ] as const)('describes the menu action while %s without mentioning a send', async (conn, reason) => {
    seed()
    useNodes.getState().setConn(NODE, conn)
    render(<SessionPage sessionId={SID} />)
    await userEvent.setup().click(screen.getByTestId('session-more'))
    const item = screen.getByTestId('menu-session-fork')
    expect(item).toHaveAttribute('aria-disabled', 'true')
    expect(item).toHaveTextContent(reason)
    expect(item).not.toHaveTextContent('sent')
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

  it('pages back through the source transcript, keeping what it got when a page fails and retrying from there', async () => {
    seed({ forked_from: { session_id: SOURCE, seq: 100 } })
    rpc.handlers['session.get'] = () => summary({ id: SOURCE, title: 'Source title' })
    // 每页 10 条消息；第三页（before_seq = 81）第一次失败
    let failures = 1
    rpc.handlers['session.history'] = (p) => {
      const { before_seq } = p as { before_seq: number }
      if (before_seq === 81 && failures-- > 0) throw rpcError('internal')
      const events = Array.from({ length: 10 }, (_, i) => before_seq - 10 + i).map((seq) => ev({ type: 'user_message', message_id: `s${seq}`, content: `source ${seq}`, by_device: 'me' }, { seq, session_id: SOURCE }))
      return { has_more: true, events }
    }
    const before = () => rpc.calls.filter((c) => c.method === 'session.history').map((c) => (c.params as { before_seq: number }).before_seq)
    const user = userEvent.setup()
    render(<SessionPage sessionId={SID} />)
    await user.click(await screen.findByTestId('fork-history-toggle'))
    const history = within(screen.getByTestId('fork-history'))
    expect(await history.findByText('source 91')).toBeInTheDocument()
    expect(before()).toEqual([101])
    await user.click(history.getByTestId('load-older'))
    expect(await history.findByRole('alert')).toBeInTheDocument()
    expect(history.getByText('source 81')).toBeInTheDocument()
    expect(before()).toEqual([101, 91, 81])
    await user.click(history.getByRole('button', { name: 'Retry loading history' }))
    expect(await history.findByText('source 61')).toBeInTheDocument()
    expect(history.queryByRole('alert')).toBeNull()
    expect(before()).toEqual([101, 91, 81, 81, 71])
  })

  it('shows that the source has been deleted', async () => {
    seed({ forked_from: { session_id: SOURCE, seq: 4 } })
    rpc.handlers['session.get'] = () => { throw rpcError('not_found') }
    render(<SessionPage sessionId={SID} />)
    expect(await screen.findByText('Source session deleted')).toBeInTheDocument()
    expect(screen.queryByTestId('fork-history-toggle')).toBeNull()
  })
})

it('folds a rewind in the source history at the pinned fork position', async () => {
  seed({ forked_from: { session_id: SOURCE, seq: 6 } })
  rpc.handlers['session.get'] = () => summary({ id: SOURCE })
  rpc.handlers['session.history'] = () => ({
    has_more: false,
    events: [
      ev({ type: 'user_message', message_id: 'm1', content: 'retained source prompt', by_device: 'me' }, { seq: 1, session_id: SOURCE }),
      ev({ type: 'turn_start', turn_id: 1, message_id: 'm1' }, { seq: 2, session_id: SOURCE }),
      ev({ type: 'user_message', message_id: 'm2', content: 'old source prompt', by_device: 'me' }, { seq: 3, session_id: SOURCE }),
      ev({ type: 'text_delta', text: 'retained source tail' }, { seq: 4, session_id: SOURCE }),
      ev({ type: 'turn_start', turn_id: 2, message_id: 'm2' }, { seq: 5, session_id: SOURCE }),
      ev({ type: 'rewind', scope: 'conversation', to_seq: 3, turn_seq: 5, message_id: 'm2', message_count: 1 }, { seq: 6, session_id: SOURCE }),
      ev({ type: 'user_message', message_id: 'm3', content: 'after fork', by_device: 'me' }, { seq: 7, session_id: SOURCE }),
    ],
  })
  const user = userEvent.setup()
  render(<SessionPage sessionId={SID} />)
  await user.click(screen.getByTestId('fork-history-toggle'))
  const history = within(screen.getByTestId('fork-history'))
  const fold = await history.findByRole('button', { name: 'Rewound 1 message' })
  expect(history.queryByText('old source prompt')).toBeNull()
  expect(history.getByText('retained source tail')).toBeInTheDocument()
  await user.click(fold)
  expect(history.getByText('old source prompt')).toBeInTheDocument()
  expect(history.queryByText('after fork')).toBeNull()
  expect(history.queryByRole('button', { name: 'Rewind to here' })).toBeNull()
  expect(history.queryByRole('button', { name: 'Restore files' })).toBeNull()
})

it('checks the target before rewinding and puts its text back in the composer', async () => {
  seed()
  const node = useNodes.getState().byId[NODE]!
  const agent = node.agents[0]!
  if (!node.info || !agent.capabilities) throw new Error('missing capabilities')
  useNodes.setState({ byId: {
    [NODE]: { ...node, info: { ...node.info, capabilities: { ...node.info.capabilities, session_rewind: true } },
      agents: [{ ...agent, capabilities: { ...agent.capabilities, rewind: true } }] },
  } })
  useSessions.getState().ingest(SID, [
    ev({ type: 'user_message', message_id: 'm1', content: 'rewrite this prompt', by_device: 'me' }, { seq: 1, session_id: SID }),
    ev({ type: 'turn_start', turn_id: 1, message_id: 'm1' }, { seq: 2, session_id: SID }),
  ])
  rpc.handlers['session.rewind_check'] = () => ({
    target: { available: true }, conversation: { available: true }, files: { available: false, reason: 'unsupported' },
  })
  rpc.handlers['session.rewind'] = () => ({ seq: 3, to_seq: 1, conversation: true, files: false })
  rpc.handlers['session.history'] = () => ({ has_more: false, events: [
    ev({ type: 'rewind', scope: 'conversation', to_seq: 1, message_id: 'm1', message_count: 1 }, { seq: 3, session_id: SID }),
  ] })
  const user = userEvent.setup()
  render(<SessionPage sessionId={SID} />)
  await user.click(screen.getByRole('button', { name: 'Rewind to here' }))
  const dialog = within(screen.getByRole('dialog'))
  expect(await dialog.findAllByText('The agent does not support this scope.')).toHaveLength(2)
  await user.click(dialog.getByRole('button', { name: /^Rewind$/ }))
  await waitFor(() => expect(screen.getByTestId('composer-input')).toHaveValue('rewrite this prompt'))
  expect(rpc.calls.find((call) => call.method === 'session.rewind_check')?.params).toEqual({ session_id: SID, message_id: 'm1' })
  expect(rpc.calls.find((call) => call.method === 'session.rewind')?.params).toEqual({ session_id: SID, message_id: 'm1', scope: 'conversation' })
})

describe('fork from an earlier turn', () => {
  function seedTurns(atTurn = true): void {
    seed()
    const node = useNodes.getState().byId[NODE]!
    if (!node.info) throw new Error('missing node info')
    useNodes.setState({ byId: {
      [NODE]: { ...node, info: { ...node.info, capabilities: { ...node.info.capabilities, session_fork_at_turn: atTurn } } },
    } })
    useSessions.getState().ingest(SID, [
      ev({ type: 'user_message', message_id: 'm1', content: 'first', by_device: 'me' }, { seq: 1, session_id: SID }),
      ev({ type: 'turn_start', turn_id: 1, message_id: 'm1' }, { seq: 2, session_id: SID }),
      ev({ type: 'text_delta', text: 'one' }, { seq: 3, session_id: SID }),
      ev({ type: 'text_done' }, { seq: 4, session_id: SID }),
      ev({ type: 'turn_done', turn_id: 1, reason: 'completed' }, { seq: 5, session_id: SID }),
      ev({ type: 'user_message', message_id: 'm2', content: 'second', by_device: 'me' }, { seq: 6, session_id: SID }),
      ev({ type: 'turn_start', turn_id: 2, message_id: 'm2' }, { seq: 7, session_id: SID }),
      ev({ type: 'text_delta', text: 'two' }, { seq: 8, session_id: SID }),
      ev({ type: 'text_done' }, { seq: 9, session_id: SID }),
      ev({ type: 'turn_done', turn_id: 2, reason: 'completed' }, { seq: 10, session_id: SID }),
    ])
  }

  it('checks that turn, says the files stay as they are, and forks with at_turn', async () => {
    seedTurns()
    rpc.handlers['session.fork_check'] = () => ({ available: true })
    rpc.handlers['session.fork'] = () => summary({ id: 'sess_child', forked_from: { session_id: SID, seq: 5 } })
    const user = userEvent.setup()
    render(<SessionPage sessionId={SID} />)
    const forks = await screen.findAllByTestId('turn-fork')
    expect(forks).toHaveLength(2)
    await user.click(forks[0]!)
    const dialog = within(screen.getByRole('dialog', { name: 'Fork from here' }))
    expect(dialog.getByTestId('fork-at-turn-note')).toHaveTextContent('Files are as they are now')
    await waitFor(() => expect(dialog.getByRole('button', { name: 'Fork session' })).toBeEnabled())
    expect(rpc.calls.find((call) => call.method === 'session.fork_check')?.params).toEqual({ session_id: SID, at_turn: 1 })
    await user.click(dialog.getByRole('button', { name: 'Fork session' }))
    await waitFor(() => expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node/s/$session', params: { node: 'bbbbbbbb', session: 'sess_child' } }))
    expect(rpc.calls.find((call) => call.method === 'session.fork')?.params).toMatchObject({ session_id: SID, at_turn: 1 })
  })

  it('explains a turn that cannot be forked and keeps the button disabled', async () => {
    seedTurns()
    rpc.handlers['session.fork_check'] = () => ({ available: false, reason: 'no_fork_point' })
    const user = userEvent.setup()
    render(<SessionPage sessionId={SID} />)
    await user.click((await screen.findAllByTestId('turn-fork'))[0]!)
    const dialog = within(screen.getByRole('dialog'))
    expect(await dialog.findByTestId('fork-unavailable')).toHaveTextContent('No fork point was recorded when this turn ended')
    expect(dialog.getByRole('button', { name: 'Fork session' })).toBeDisabled()
    expect(rpc.calls.some((call) => call.method === 'session.fork')).toBe(false)
  })

  it('the last turn forks from the end of the session without a check, like the menu item', async () => {
    seedTurns(false)
    rpc.handlers['session.fork'] = () => summary({ id: 'sess_child', forked_from: { session_id: SID, seq: 10 } })
    const user = userEvent.setup()
    render(<SessionPage sessionId={SID} />)
    const forks = await screen.findAllByTestId('turn-fork')
    expect(forks).toHaveLength(1)
    await user.click(forks[0]!)
    const dialog = within(screen.getByRole('dialog', { name: 'Fork session' }))
    expect(dialog.queryByTestId('fork-at-turn-note')).toBeNull()
    await user.click(dialog.getByRole('button', { name: 'Fork session' }))
    await waitFor(() => expect(h.navigate).toHaveBeenCalled())
    expect(rpc.calls.some((call) => call.method === 'session.fork_check')).toBe(false)
    expect(rpc.calls.find((call) => call.method === 'session.fork')?.params).not.toHaveProperty('at_turn')
  })
})
