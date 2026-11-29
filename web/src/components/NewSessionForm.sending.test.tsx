// 新建会话时第一条消息的显示（web.md § 4.5）：`session.create` 还没回来时先在输入框上方显示「发送中」气泡；
// 建好之后记成已发送的发送中消息（会话页据此立刻显示），失败时气泡消失、文字放回输入框。
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { gitProject, mockAgent, nodeEntry, nodeInfo, resetSeq, summary } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { resetDb } from '@/db'
import { resetDrafts, useDrafts } from '@/stores/drafts'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { NewSessionForm } from './NewSessionForm'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

const NODE = 'n'.repeat(32)
let rpc: FakeRpc

beforeEach(async () => {
  resetSeq()
  navigate.mockReset()
  rpc = new FakeRpc()
  setRpc(rpc)
  await resetDb()
  resetDrafts()
  usePrefs.setState({ lastUsed: {}, lastWorkspace: {}, customModels: {} })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useUi.setState({ toasts: [] })
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent()], projects: [gitProject('app')], info: nodeInfo() }) }, order: [NODE], loaded: true })
})
afterEach(() => setRpc(null))

async function send(text: string) {
  const user = userEvent.setup()
  render(<NewSessionForm nodeId={NODE} project="app" />)
  await user.type(screen.getByTestId('composer-input'), text)
  await user.click(screen.getByTestId('composer-send'))
}

describe('new-session form: the first message while the session is being created', () => {
  it('shows a sending bubble right away, then hands the message to the session page as sent', async () => {
    let finish: (v: unknown) => void = () => {}
    rpc.handlers['session.create'] = () => new Promise((r) => (finish = r))
    await send('fix the login bug')

    const bubble = await screen.findByTestId('new-session-sending')
    expect(bubble).toHaveTextContent('fix the login bug')
    expect(bubble.querySelector('[data-testid="message-user"]')).toHaveAttribute('data-state', 'sending')
    expect(screen.getByTestId('composer-input')).toHaveValue('')
    expect(navigate).not.toHaveBeenCalled()

    finish(summary({ id: 's1', project: 'app' }))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ to: '/n/$node/s/$session', params: expect.objectContaining({ session: 's1' }) })))
    const params = rpc.calls.find((c) => c.method === 'session.create')!.params as { message_id: string }
    expect(useDrafts.getState().inflight[params.message_id]).toMatchObject({ sessionId: 's1', content: 'fix the login bug', accepted: true })
  })

  it('removes the bubble and puts the text back when creating fails', async () => {
    rpc.handlers['session.create'] = () => {
      throw rpcError('agent_unavailable')
    }
    await send('fix the login bug')
    await waitFor(() => expect(screen.getByTestId('composer-input')).toHaveValue('fix the login bug'))
    expect(screen.queryByTestId('new-session-sending')).toBeNull()
    expect(useDrafts.getState().inflight).toEqual({})
    expect(navigate).not.toHaveBeenCalled()
  })
})
