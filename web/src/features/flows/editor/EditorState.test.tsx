import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowValidateResult } from '@/protocol'
import { builtinFlow, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { forgetLibrary, onFlowChanged, seed, syncLibrary } from '../library/store'
import { EditorPage } from './EditorPage'

vi.mock('@tanstack/react-router', async orig => ({
  ...(await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn()),
  useBlocker: () => ({ status: 'idle' }),
}))

const node = 'n'.repeat(32)
const flow = builtinFlow({ id: 'mine', builtin: false, name: 'Original', updated_ms: 2, roles: { writer: {} },
  body: [{ kind: 'agent', id: 'write', role: 'writer', prompt: 'Write' }] })
const save = () => screen.getByRole('button', { name: 'Save' })
const openStep = async () => fireEvent.click(await screen.findByRole('button', { name: /^Agent step/ }))
let rpc: FakeRpc

beforeEach(() => {
  forgetLibrary()
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } })
  useNodes.setState({ order: [node], byId: { [node]: nodeEntry({ id: node, info }) } })
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers[METHODS.FLOW_GET] = () => flow
})
afterEach(() => setRpc(null))

it.each(['errors', 'warnings'])('keeps the editor usable with future codes in %s', async key => {
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, [key]: [{ code: 'future', node: 'write', field: 'prompt' }] })
  render(<EditorPage node={node} id="mine" />)
  expect(await screen.findByRole('button', { name: /^Agent step/ })).toHaveTextContent(key === 'warnings' ? 'Warning' : 'Needs changes')
  await openStep()
  expect(await screen.findByText(/this version does not understand \(future\)/)).toBeVisible()
  const input = screen.getByLabelText('Instructions')
  expect(input).toBeEnabled()
  fireEvent.change(input, { target: { value: 'Revised' } })
  expect(screen.getByText('Unsaved changes')).toBeVisible()
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [], warnings: [], bounds: flow.bounds, [key]: [{ code: 'future' }] })
  expect(await screen.findByText(/this version does not understand \(future\)/)).toBeVisible()
  if (key === 'errors') expect(save()).toBeDisabled()
  else expect(save()).toBeEnabled()
})

it('shows a step-wide issue exactly once, outside the individual enum and list fields', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, errors: [{ node: 'write', code: 'size' }],
    body: [{ ...flow.body[0], outputs: { x: { type: 'enum', values: ['a', 'b'] }, y: { type: 'list', fields: ['title'], max_items: 1 } } }] })
  render(<EditorPage node={node} id="mine" />)
  await openStep()
  expect(await screen.findByLabelText('Value 1')).toHaveAttribute('aria-invalid', 'false')
  expect(screen.getByLabelText('Item field 1')).toHaveAttribute('aria-invalid', 'false')
  expect(screen.getByText(/Check the size and count/)).toBeVisible()
})

it.each([true, false])('asks the node about a missing list entry (exists = %s)', async exists => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  await syncLibrary(node)
  if (!exists) rpc.handlers[METHODS.FLOW_GET] = () => { throw rpcError('not_found') }
  render(<EditorPage node={node} id="mine" />)
  if (exists) expect(await screen.findByDisplayValue('Original')).toBeVisible()
  else expect(await screen.findByText(/This flow no longer exists/)).toBeVisible()
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_GET)?.params).toEqual({ id: 'mine' })
})

it('closes the step deletion dialog when a remote edit replaces the definition', async () => {
  render(<EditorPage node={node} id="mine" />)
  await openStep()
  fireEvent.keyDown(await screen.findByRole('button', { name: /^Agent step/ }), { key: 'Delete' })
  expect(await screen.findByRole('dialog')).toHaveTextContent('Delete these steps?')
  const remote = { ...flow, id: 'mine', builtin: false, updated_ms: 3, created_ms: 1, name: 'Newer', bounds: flow.bounds! }
  rpc.handlers[METHODS.FLOW_GET] = () => remote
  act(() => onFlowChanged(node, { id: 'mine', flow: remote, deleted: false }))
  expect(await screen.findByDisplayValue('Newer')).toBeVisible()
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(screen.getByLabelText('Instructions')).toHaveValue('Write')
  expect(screen.getByText('Saved')).toBeVisible()
})

it('explains why a used role cannot be removed', async () => {
  render(<EditorPage node={node} id="mine" />)
  fireEvent.click(await screen.findByRole('button', { name: /^Role 1/ }))
  fireEvent.click(within(screen.getByRole('group', { name: 'Role 1' })).getByText('More'))
  expect(screen.getByRole('button', { name: 'Delete role' })).toBeDisabled()
  expect(screen.getByText('Used by Agent step')).toBeVisible()
})

it('shows draft issues immediately and enables saving only after validating the draft', async () => {
  let finish!: (value: FlowValidateResult) => void
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => new Promise<FlowValidateResult>(r => { finish = r })
  seed(node, { ...flow, warnings: [{ code: 'unknown' }] }, true)
  render(<EditorPage node={node} id="new" />)
  expect(screen.getByText(/this version does not understand \(unknown\)/)).toBeVisible()
  expect(save()).toBeDisabled()
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_VALIDATE))
  await act(async () => finish({ errors: [], warnings: [], bounds: flow.bounds }))
  expect(screen.queryByText(/this version does not understand/)).toBeNull()
  expect(save()).toBeEnabled()
})

it('shows offline, loading and retry states for an unlisted flow without assuming deletion', async () => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  await syncLibrary(node)
  let reject!: (error: Error) => void
  rpc.handlers[METHODS.FLOW_GET] = () => new Promise((_, fail) => { reject = fail })
  useNodes.getState().patch(node, { conn: 'peer_offline' })
  render(<EditorPage node={node} id="mine" />)
  expect(screen.getByText('Connect to the node to check and save changes.')).toBeVisible()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_GET)
  act(() => useNodes.getState().patch(node, { conn: 'ready' }))
  expect(screen.getByText('Loading…')).toBeVisible()
  await act(async () => reject(rpcError('forbidden')))
  expect(screen.getByText('Could not read flows. Try again.')).toBeVisible()
  expect(screen.queryByText('This flow no longer exists.')).toBeNull()
  rpc.handlers[METHODS.FLOW_GET] = () => flow
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
  expect(await screen.findByDisplayValue('Original')).toBeVisible()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
})

it.each([true, false])('checks for deletion after reconnect, preserving edits when dirty = %s', async dirty => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [flow] })
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [], warnings: [], bounds: flow.bounds })
  await syncLibrary(node)
  render(<EditorPage node={node} id="mine" />)
  await openStep()
  const input = await screen.findByLabelText('Instructions')
  act(() => useNodes.getState().patch(node, { conn: 'peer_offline' }))
  if (dirty) fireEvent.change(input, { target: { value: 'Offline work' } })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  rpc.handlers[METHODS.FLOW_GET] = () => { throw rpcError('not_found') }
  act(() => useNodes.getState().patch(node, { conn: 'ready' }))
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(1)
  await act(() => syncLibrary(node))
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
  if (!dirty) {
    expect(await screen.findByText('This flow no longer exists.')).toBeVisible()
    expect(screen.queryByLabelText('Instructions')).toBeNull()
    return
  }
  expect(await screen.findByText(/deleted elsewhere/)).toBeVisible()
  expect(screen.getByLabelText('Instructions')).toHaveValue('Offline work')
  const recover = screen.getByRole('button', { name: 'Save as a new flow' })
  await waitFor(() => expect(recover).toBeEnabled(), { timeout: 2500 })
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw rpcError('forbidden') }
  fireEvent.click(recover)
  await screen.findByText('This connection cannot change flows.')
  expect(screen.getByLabelText('Instructions')).toHaveValue('Offline work')
  rpc.handlers[METHODS.FLOW_PUT] = params => ({ ...flow, ...(params as { flow: object }).flow })
  fireEvent.click(recover)
  await waitFor(() => expect(rpc.methods().filter(m => m === METHODS.FLOW_PUT)).toHaveLength(2))
  const puts = rpc.calls.filter(c => c.method === METHODS.FLOW_PUT).map(c => c.params)
  expect(puts[0]).toMatchObject({ flow: { id: expect.stringMatching(/^[a-f0-9-]{36}$/), body: [{ prompt: 'Offline work' }] } })
  expect(puts[0]).not.toHaveProperty('if_updated_ms')
  expect(puts[1]).toEqual(puts[0])
  // 保留原路由，检查跳转完成之前旧编辑器给出的状态。
  expect(await screen.findByText('Saved')).toBeVisible()
  await act(async () => {})
  expect(screen.queryByText('This flow no longer exists.')).toBeNull()
  expect(screen.queryByText(/deleted elsewhere/)).toBeNull()
})

it('rechecks each fresh omission, preserving edits across a read failure and a newer remote result', async () => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  await syncLibrary(node)
  render(<EditorPage node={node} id="mine" />)
  fireEvent.change(await screen.findByLabelText('Flow name'), { target: { value: 'Local' } })
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(1)
  rpc.handlers[METHODS.FLOW_GET] = () => { throw rpcError('forbidden') }
  await act(() => syncLibrary(node))
  expect(await screen.findByText('Could not read flows. Try again.')).toBeVisible()
  expect(screen.queryByText(/deleted elsewhere/)).toBeNull()
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, name: 'Remote', updated_ms: 4 })
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
  expect(await screen.findByText(/changed elsewhere/)).toBeVisible()
  expect(screen.getByDisplayValue('Local')).toBeVisible()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(3)
})

it.each([true, false])('shows seeded parallel definitions read-only with their issues without the capability (draft = %s)', async drafted => {
  seed(node, { ...flow, body: [{ kind: 'parallel', id: 'p', branches: [{ body: [] }, { body: [] }] }], errors: [{ code: 'too_parallel' }] }, drafted)
  render(<EditorPage node={node} id="new" />)
  expect(screen.getByLabelText('Flow name')).toHaveAttribute('readonly')
  expect(screen.queryByRole('button', { name: 'Save' })).toBeNull()
  expect(screen.getByText('Too many steps run at once (at most 16).')).toBeVisible()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_VALIDATE)
})

it.each([true, false])('validates seeded serial definitions normally without the parallel capability (draft = %s)', async drafted => {
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [], warnings: [], bounds: flow.bounds })
  seed(node, flow, drafted)
  render(<EditorPage node={node} id="new" />)
  expect(screen.getByLabelText('Flow name')).not.toHaveAttribute('readonly')
  await waitFor(() => expect(save()).toBeEnabled(), { timeout: 2500 })
  expect(rpc.methods()).toContain(METHODS.FLOW_VALIDATE)
})
