// 刚发出的消息不藏在骨架屏后面（web.md § 4.5）：新建会话跳过来时历史还没拉回来，第一条消息已经被 daemon 接受，先显示它。
import { render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mockAgent, nodeEntry, resetSeq, summary } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { resetDrafts, useDrafts } from '@/stores/drafts'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn', session: 'sess_a' }))
vi.mock('@/features/preview/availability', async (orig) => ({ ...(await orig<object>()), usePreviewTemplate: () => null }))
// 历史一直没拉回来：openSession 什么都不做
vi.mock('@/features/session/actions', async (orig) => ({
  ...(await orig<object>()),
  openSession: vi.fn(async () => {}),
  closeSession: vi.fn(async () => {}),
}))

import { SessionPage } from './SessionPage'

const NODE = 'n'.repeat(32)
const SID = 'sess_a'

beforeEach(() => {
  resetSeq()
  setRpc(new FakeRpc())
  resetDrafts()
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent()] }) }, order: [NODE], loaded: true })
  useSessions.setState({ list: { [SID]: { ...summary({ id: SID, status: 'starting' }), node_id: NODE, cached_seq: 0 } }, pending: {}, open: {} })
})
afterEach(() => setRpc(null))

describe('SessionPage while the history is still loading', () => {
  it('shows the message that was just accepted instead of the skeleton', () => {
    useDrafts.getState().startInflight({ messageId: 'm1', sessionId: SID, content: 'fix the login bug', attachments: [], createdAt: 1, queued: false, accepted: true })
    const { container } = render(<SessionPage sessionId={SID} />)
    const bubble = screen.getByTestId('message-user')
    expect(bubble).toHaveTextContent('fix the login bug')
    expect(bubble).toHaveAttribute('data-state', 'accepted')
    expect(container.querySelector('[aria-busy="true"]')).toBeNull()
  })

  it('keeps the skeleton when nothing was just sent', () => {
    render(<SessionPage sessionId={SID} />)
    // 骨架旁边有一句只给读屏的「正在加载会话…」（role=status）
    expect(screen.getByText('Loading the session…').closest('[role="status"]')).not.toBeNull()
    expect(screen.queryByTestId('message-user')).toBeNull()
  })
})
