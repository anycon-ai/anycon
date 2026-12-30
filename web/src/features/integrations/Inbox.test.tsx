import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useEffect } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { IntegrationInboxItem } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { IntegrationInboxList, IntegrationTodoSource, useIntegrationInbox } from './Inbox'

const NODE = 'node'
const MESSAGE: IntegrationInboxItem = {
  can_reply: true,
  connection_id: 'github',
  connection_label: 'Demo repository',
  event: 'issue_comment.created',
  id: 'inbox-id',
  received_at_ms: 1_700_000_000_000,
  sender: '12345',
  source: { repository_id: '987', number: '42' },
  text: 'Investigate the error',
}
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  const info = nodeInfo()
  info.capabilities.integrations = true
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, conn: 'ready', info }) }, order: [NODE], loaded: true })
})

afterEach(() => setRpc(null))

describe('external task actions', () => {
  it('requires reviewing the task before creating a to-do', async () => {
    rpc.handlers['integration.accept'] = () => ({ id: 'todo-1' })
    const user = userEvent.setup()
    render(<IntegrationInboxList entries={[{ nodeId: NODE, item: MESSAGE }]} onChange={() => undefined} active />)
    await user.click(screen.getByRole('button', { name: 'Review task' }))
    const dialog = await screen.findByRole('dialog', { name: 'Review task' })
    expect(within(dialog).getByRole('textbox', { name: 'Description' })).toHaveValue('Investigate the error')
    expect(rpc.methods()).not.toContain('integration.accept')
    await user.click(within(dialog).getByRole('button', { name: 'Add to to-do list' }))
    await waitFor(() => expect(rpc.calls[0]).toMatchObject({
      method: 'integration.accept',
      params: { id: MESSAGE.id, title: 'Investigate the error', description: 'Investigate the error' },
    }))
  })

  it('shows the bound recipient and complete reply text before queuing from a to-do', async () => {
    rpc.handlers['integration.inbox'] = () => ({ items: [{ ...MESSAGE, text: null, todo_id: 'todo-1' }] })
    rpc.handlers['integration.reply'] = () => ({ id: 'delivery-1', state: 'queued' })
    const user = userEvent.setup()
    render(<IntegrationTodoSource nodeId={NODE} todoId="todo-1" />)
    await user.click(await screen.findByRole('button', { name: 'Reply to source' }))
    await user.type(screen.getByRole('textbox', { name: 'Reply text' }), 'Verified the fix.')
    await user.click(screen.getByRole('button', { name: 'Preview reply' }))
    const preview = screen.getByRole('dialog', { name: 'Reply to source' })
    expect(preview).toHaveTextContent('Demo repository')
    expect(preview).toHaveTextContent('Verified the fix.')
    expect(preview).toHaveTextContent('987')
    expect(rpc.methods()).not.toContain('integration.reply')
    await user.click(screen.getByRole('button', { name: 'Confirm and queue reply' }))
    await waitFor(() => expect(rpc.calls[1]).toMatchObject({
      method: 'integration.reply',
      params: { id: MESSAGE.id, request_id: expect.any(String), text: 'Verified the fix.' },
    }))
  })

  it('closes an open reply when the node takes away reply permission', async () => {
    const user = userEvent.setup()
    const inbox = render(<IntegrationInboxList entries={[{ nodeId: NODE, item: MESSAGE }]} onChange={() => undefined} active />)
    await user.click(screen.getByRole('button', { name: 'Reply to source' }))
    expect(screen.getByRole('dialog', { name: 'Reply to source' })).toBeInTheDocument()
    inbox.rerender(<IntegrationInboxList entries={[{ nodeId: NODE, item: { ...MESSAGE, can_reply: false } }]} onChange={() => undefined} active />)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Reply to source' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Review task' })).toBeEnabled()
    expect(rpc.methods()).not.toContain('integration.reply')
  })

  it('explains the UTF-8 byte limit before enabling reply preview', async () => {
    const user = userEvent.setup()
    render(<IntegrationInboxList entries={[{ nodeId: NODE, item: MESSAGE }]} onChange={() => undefined} active />)
    await user.click(screen.getByRole('button', { name: 'Reply to source' }))
    const input = screen.getByRole('textbox', { name: 'Reply text' })
    const preview = screen.getByRole('button', { name: 'Preview reply' })
    const exact = `${'界'.repeat(2730)}xy`
    fireEvent.change(input, { target: { value: `${exact}z` } })
    expect(screen.getByText('Shorten the reply to 8192 UTF-8 bytes or fewer.')).toBeInTheDocument()
    expect(preview).toBeDisabled()
    fireEvent.change(input, { target: { value: exact } })
    expect(preview).toBeEnabled()
  })

  it('checks an ordinary to-do once for an integration source', async () => {
    vi.useFakeTimers()
    try {
      rpc.handlers['integration.inbox'] = () => ({ items: [] })
      render(<IntegrationTodoSource nodeId={NODE} todoId="ordinary" />)
      await act(async () => { await Promise.resolve() })
      await act(async () => { await vi.advanceTimersByTimeAsync(60_000) })
      expect(rpc.methods()).toEqual(['integration.inbox'])
      expect(screen.queryByRole('button', { name: 'Reply to source' })).toBeNull()
    } finally {
      vi.useRealTimers()
    }
  })

  it('leaves the external inbox hidden when a new node has no known tasks and is offline', () => {
    useNodes.getState().setConn(NODE, 'peer_offline')
    function Inbox() {
      const { entries, warnings, refresh } = useIntegrationInbox([NODE], true)
      return <IntegrationInboxList entries={entries} warnings={warnings} onChange={refresh} active />
    }
    render(<Inbox />)
    expect(screen.queryByRole('heading', { name: 'External tasks' })).toBeNull()
    expect(rpc.methods()).not.toContain('integration.inbox')
  })

  it('returns to the latest page after ignoring the last task on an older page', async () => {
    const older = { ...MESSAGE, id: 'older', text: 'Check the older report' }
    let ignored = false
    rpc.handlers['integration.inbox'] = (params) => {
      const cursor = (params as { cursor?: string }).cursor
      return cursor === 'older-cursor'
        ? { items: ignored ? [] : [older] }
        : { items: [MESSAGE], next_cursor: 'older-cursor' }
    }
    rpc.handlers['integration.ignore'] = () => {
      ignored = true
      return {}
    }
    const user = userEvent.setup()
    render(<PagedInbox />)
    await user.click(await screen.findByRole('button', { name: 'Older external tasks on test-node' }))
    expect(await screen.findByText('Check the older report')).toBeInTheDocument()
    expect(screen.queryByText('Investigate the error')).toBeNull()
    await user.click(screen.getByRole('button', { name: 'Ignore task' }))
    await user.click(within(screen.getByRole('dialog', { name: 'Ignore task' })).getByRole('button', { name: 'Ignore task' }))
    await waitFor(() => expect(screen.queryByText('Check the older report')).toBeNull())
    await user.click(screen.getByRole('button', { name: 'Latest external tasks on test-node' }))
    expect(await screen.findByText('Investigate the error')).toBeInTheDocument()
    expect(rpc.calls.filter((call) => call.method === 'integration.inbox').map((call) => call.params)).toEqual([
      { pending_only: true },
      { pending_only: true, cursor: 'older-cursor' },
      { pending_only: true, cursor: 'older-cursor' },
      { pending_only: true },
    ])
  })

  it('drops the page cursor and disregards an in-flight older page when pairing is lost', async () => {
    const { promise: older, resolve: finishOlder } = Promise.withResolvers<{ items: IntegrationInboxItem[] }>()
    rpc.handlers['integration.inbox'] = (params) => (params as { cursor?: string }).cursor
      ? older
      : { items: [MESSAGE], next_cursor: 'older-cursor' }
    const user = userEvent.setup()
    render(<PagedInbox />)
    await user.click(await screen.findByRole('button', { name: 'Older external tasks on test-node' }))
    await waitFor(() => expect(rpc.calls).toHaveLength(2))
    await act(async () => {
      useNodes.getState().setConn(NODE, 'noise_failed')
    })
    await act(async () => {
      finishOlder({ items: [{ ...MESSAGE, text: 'Expired authorization response' }] })
      await older
    })
    expect(screen.queryByText('Investigate the error')).toBeNull()
    expect(screen.queryByText('Expired authorization response')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Latest external tasks on test-node' })).toBeNull()
    await act(async () => {
      useNodes.getState().setConn(NODE, 'ready')
    })
    expect(await screen.findByText('Investigate the error')).toBeInTheDocument()
    expect(rpc.calls.at(-1)?.params).toEqual({ pending_only: true })
  })

  it('keeps a reply preview on refresh failure but disables it and clears it if authorization is lost', async () => {
    rpc.handlers['integration.inbox'] = () => ({ items: [MESSAGE] })
    const user = userEvent.setup()
    function Inbox({ revision }: { revision: number }) {
      const { entries, warnings, refresh } = useIntegrationInbox([NODE], true)
      useEffect(() => { if (revision > 0) refresh() }, [revision, refresh])
      return <IntegrationInboxList entries={entries} warnings={warnings} onChange={refresh} active />
    }

    const screenView = render(<Inbox revision={0} />)
    await user.click(await screen.findByRole('button', { name: 'Reply to source' }))
    await user.type(screen.getByRole('textbox', { name: 'Reply text' }), 'Draft is retained.')
    await user.click(screen.getByRole('button', { name: 'Preview reply' }))
    rpc.handlers['integration.inbox'] = () => { throw rpcError('internal') }
    screenView.rerender(<Inbox revision={1} />)
    const preview = screen.getByRole('dialog', { name: 'Reply to source' })
    expect(await within(preview).findByText('Refresh the external task before continuing.')).toBeInTheDocument()
    expect(within(preview).getByText('Draft is retained.')).toBeInTheDocument()
    expect(within(preview).getByRole('button', { name: 'Confirm and queue reply' })).toBeDisabled()

    rpc.handlers['integration.inbox'] = () => { throw rpcError('forbidden') }
    screenView.rerender(<Inbox revision={2} />)
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(screen.queryByText('Investigate the error')).toBeNull()
    expect(rpc.methods()).not.toContain('integration.reply')
  })
})

function PagedInbox() {
  const { entries, warnings, navigation, refresh, navigate } = useIntegrationInbox([NODE], true)
  return <IntegrationInboxList entries={entries} warnings={warnings} navigation={navigation} onNavigate={navigate} onChange={refresh} active />
}
