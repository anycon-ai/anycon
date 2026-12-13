import type { ComponentProps } from 'react'
import { render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS } from '@/protocol'
import { builtinFlow, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { FlowStartForm } from './FlowStartForm'

vi.mock('@tanstack/react-router', async orig => {
  const { mockRouter, StubLink } = await import('@/test/routerMock')
  return {
    ...mockRouter(await orig<object>(), vi.fn()),
    Link: ({ hash, ...props }: ComponentProps<typeof StubLink> & { hash?: string }) => <StubLink {...props} to={props.to + (hash ? '#' + hash : '')} />,
  }
})
const N = 'n'.repeat(32)
let rpc: FakeRpc
beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  useNodes.setState({ order: [N], byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true, flow_parallel: true } }), agents: [mockAgent({ options: [{ id: 'no_push', label: 'No push', kind: 'bool', default: true }] })] }) } })
  rpc.handlers[METHODS.FLOW_GET] = () => builtinFlow({ id: 'mine', roles: { writer: {} }, body: [], bounds: { max_dispatches: 8, max_parallel: 4 } })
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { max_sessions: 2 } })
})
afterEach(() => setRpc(null))

function open() {
  render(<FlowStartForm flowId="mine" item={{ ...todoItem({ id: 't1' }), node_id: N, unsynced: false }} project="proj" worktreeReady busy={false} setBusy={vi.fn()} onClose={vi.fn()} />)
}

it('warns when concurrent demand exceeds slots, links to node flow settings and permits start', async () => {
  open()
  expect(await screen.findByText('Up to 4 sessions at a time')).toBeVisible()
  expect(await screen.findByText(/This node gives flows 2 session slots/)).toBeVisible()
  expect(screen.getByRole('link', { name: 'Flow settings for this node' })).toHaveAttribute('href', '/flows#flow-settings-' + N)
  await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled())
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_CONFIG_GET)?.params).toEqual({})
})

it('shows the bound without a warning when slots suffice', async () => {
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { max_sessions: 4 } })
  open()
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_CONFIG_GET))
  expect(await screen.findByText('Up to 4 sessions at a time')).toBeVisible()
  expect(screen.queryByText(/This node gives flows/)).toBeNull()
})

it('does not read slot settings for serial flows', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => builtinFlow({ body: [], bounds: { max_dispatches: 1, max_parallel: 1 } })
  open()
  await screen.findByText('This flow can dispatch up to 1 session.')
  expect(rpc.methods()).not.toContain(METHODS.FLOW_CONFIG_GET)
  expect(screen.queryByText(/sessions at a time/)).toBeNull()
})

it('uses the singular form when the node has one session slot', async () => {
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { max_sessions: 1 } })
  open()
  expect(await screen.findByText('This node gives flows 1 session slot, so fewer sessions will run at once.')).toBeVisible()
})
