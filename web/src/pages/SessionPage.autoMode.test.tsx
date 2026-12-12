// 镜像会话停在「自动」模式、而 agent 现在的模式里已没有它：最新那条 invalid_settings 错误写明原因（web.md § 16.4）。
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { SessionSummary } from '@/protocol'
import { ev, nodeEntry, resetSeq, summary } from '@/test/factories'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { FakeRpc } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), { node: 'nnnnnnnn', session: 'sess_a' }))
vi.mock('@/features/preview/availability', async (orig) => ({ ...(await orig<object>()), usePreviewTemplate: () => null }))
vi.mock('@/features/session/actions', async (orig) => ({
  ...(await orig<object>()),
  openSession: vi.fn(async () => {}),
  closeSession: vi.fn(async () => {}),
}))

import { SessionPage } from './SessionPage'

const NODE = 'n'.repeat(32)
const SID = 'sess_a'
const EXPLANATION = "Auto mode is not available for this agent right now: trust in its node's reviewer was turned off, or that node no longer offers a reviewer. Choose another permission mode and send again."
const OLD = 'invalid setting model: unknown model'
const LATEST = 'invalid setting mode: unknown mode auto'

function seed(over: Partial<SessionSummary> = {}, withAuto = false): void {
  resetSeq()
  const modes = mirroredAgent().modes ?? []
  const agent = mirroredAgent({ modes: withAuto ? [...modes, { id: 'auto', label: 'Auto', risk: 'normal' }] : modes })
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [agent] }) }, order: [NODE], loaded: true })
  useSessions.setState({
    list: { [SID]: { ...summary({ id: SID, agent: agent.id, settings: { mode: 'auto' }, ...over }), node_id: NODE, cached_seq: 0 } },
    pending: {},
    open: {},
  })
  useSessions.getState().openStart(NODE, SID, [
    ev({ type: 'user_message', message_id: 'm1', content: 'one', by_device: 'me' }),
    ev({ type: 'error', code: 'invalid_settings', message: OLD, recoverable: true }),
    ev({ type: 'user_message', message_id: 'm2', content: 'two', by_device: 'me' }),
    ev({ type: 'error', code: 'invalid_settings', message: LATEST, recoverable: true }),
  ])
  useSessions.getState().openPatch(SID, { phase: 'ready', watching: true })
}

beforeEach(() => setRpc(new FakeRpc()))
afterEach(() => setRpc(null))

describe('SessionPage: Auto mode no longer available', () => {
  it('explains only the newest error; older invalid_settings errors keep their own text', () => {
    seed({ status: 'idle' })
    render(<SessionPage sessionId={SID} />)
    const blocks = screen.getAllByTestId('error-block')
    expect(blocks).toHaveLength(2)
    expect(blocks[0]).toHaveTextContent(OLD)
    expect(blocks[0]).not.toHaveTextContent('Auto mode is not available')
    expect(blocks[1]).toHaveTextContent(EXPLANATION)
    expect(blocks[1]).not.toHaveTextContent(LATEST)
  })

  it('keeps explaining while a mode change is only queued behind a running turn', async () => {
    const user = userEvent.setup()
    seed({ status: 'running' })
    render(<SessionPage sessionId={SID} />)
    expect(screen.getAllByTestId('error-block')[1]).toHaveTextContent(EXPLANATION)
    await user.click(screen.getByTestId('option-mode'))
    await user.click(await screen.findByTestId('option-mode-default'))
    expect(screen.getByTestId('option-mode')).toHaveAttribute('data-pending')
    expect(within(screen.getAllByTestId('error-block')[1]!).getByText(EXPLANATION)).toBeInTheDocument()
  })

  it('shows the raw errors while the agent still lists Auto', () => {
    seed({ status: 'idle' }, true)
    render(<SessionPage sessionId={SID} />)
    expect(screen.queryByText(EXPLANATION)).toBeNull()
    expect(screen.getAllByTestId('error-block')[1]).toHaveTextContent(LATEST)
  })
})
