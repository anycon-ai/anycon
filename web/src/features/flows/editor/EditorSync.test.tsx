import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type Flow } from '@/protocol'
import { builtinFlow, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { forgetLibrary, onFlowChanged, syncLibrary } from '../library/store'
import { EditorPage } from './EditorPage'

vi.mock('@tanstack/react-router', async orig => ({
  ...(await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn()),
  useBlocker: () => ({ status: 'idle' }),
}))

const node = 'n'.repeat(32)
const original = builtinFlow({ id: 'mine', name: 'Original', builtin: false, updated_ms: 2 })
const remote = { ...original, id: 'mine', name: 'Remote', builtin: false, updated_ms: 4, created_ms: 1, bounds: original.bounds! }
const valid = { errors: [], warnings: [], bounds: original.bounds }
const readError = 'Could not read flows. Try again.'
const validationError = 'Could not validate the flow.'
const timeout = () => { throw new RpcCallError('timeout', '') }
const button = (name: string) => screen.getByRole('button', { name })
const remove = () => act(() => onFlowChanged(node, { id: 'mine', deleted: true }))
const update = () => act(() => onFlowChanged(node, { id: 'mine', deleted: false, flow: remote }))
let rpc: FakeRpc

beforeEach(async () => {
  forgetLibrary()
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } })
  useNodes.setState({ order: [node], byId: { [node]: nodeEntry({ id: node, info }) } })
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers[METHODS.FLOW_GET] = () => original
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => valid
  render(<EditorPage node={node} id="mine" />)
  await screen.findByDisplayValue('Original')
})
afterEach(() => setRpc(null))

function edit() {
  fireEvent.change(screen.getByLabelText('Flow name'), { target: { value: 'Local' } })
}

async function failRead() {
  rpc.handlers[METHODS.FLOW_GET] = timeout
  rpc.handlers[METHODS.FLOW_VALIDATE] = timeout
  edit()
  await act(() => syncLibrary(node))
  expect(await screen.findByText(readError)).toBeVisible()
}

it('clears a failed probe when a change arrives and allows retrying validation', async () => {
  await failRead()
  update()
  expect(screen.getByText(/changed elsewhere/)).toBeVisible()
  expect(screen.queryByText(readError)).toBeNull()
  expect(await screen.findByText(validationError)).toBeVisible()
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => valid
  fireEvent.click(button('Retry'))
  await waitFor(() => expect(button('Save')).toBeEnabled(), { timeout: 2500 })
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
  expect(screen.getByDisplayValue('Local')).toBeVisible()
})

it('shows both failures and retries each request independently', async () => {
  await failRead()
  const validation = await screen.findByText(validationError)
  const read = screen.getByText(readError)
  expect(validation).toHaveAttribute('role', 'alert')
  expect(read).toHaveAttribute('role', 'alert')
  expect(button('Save')).toBeDisabled()
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => valid
  fireEvent.click(within(validation).getByRole('button', { name: 'Retry' }))
  await waitFor(() => expect(button('Save')).toBeEnabled(), { timeout: 2500 })
  expect(screen.queryByText(validationError)).toBeNull()
  expect(read).toBeVisible()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
  rpc.handlers[METHODS.FLOW_GET] = () => remote
  fireEvent.click(within(read).getByRole('button', { name: 'Retry' }))
  expect(await screen.findByText(/changed elsewhere/)).toBeVisible()
  expect(screen.queryByText(readError)).toBeNull()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_VALIDATE)).toHaveLength(2)
  expect(screen.getByDisplayValue('Local')).toBeVisible()
})

it('keeps an in-flight delete and its error across replacement and removal of the definition', async () => {
  const user = userEvent.setup()
  let reject!: (error: Error) => void
  rpc.handlers[METHODS.FLOW_DELETE] = () => new Promise((_, fail) => { reject = fail })
  await user.click(button('More'))
  await user.click(await screen.findByRole('menuitem', { name: 'Delete' }))
  const dialog = await screen.findByRole('dialog', { name: 'Delete “Original”?' })
  await user.click(within(dialog).getByRole('button', { name: 'Delete' }))
  expect(rpc.methods()).toContain(METHODS.FLOW_DELETE)
  rpc.handlers[METHODS.FLOW_GET] = () => remote
  update()
  expect(await screen.findByRole('dialog', { name: 'Delete “Remote”?' })).toBe(dialog)
  remove()
  await screen.findByText('This flow no longer exists.')
  expect(within(dialog).getByRole('button', { name: 'Cancel' })).toBeDisabled()
  await act(async () => reject(rpcError('forbidden')))
  expect(within(dialog).getByRole('alert')).toHaveTextContent('This connection cannot change flows.')
  expect(within(dialog).getByRole('button', { name: 'Delete' })).toBeDisabled()
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
  expect(screen.queryByRole('dialog')).toBeNull()
})

it('keeps the recovered flow after editing and reverting before navigation finishes', async () => {
  edit()
  remove()
  rpc.handlers[METHODS.FLOW_PUT] = params => ({ ...original, ...(params as { flow: Flow }).flow })
  await waitFor(() => expect(button('Save as a new flow')).toBeEnabled(), { timeout: 2500 })
  fireEvent.click(button('Save as a new flow'))
  await screen.findByText('Saved')
  const name = screen.getByLabelText('Flow name')
  fireEvent.change(name, { target: { value: 'Temporary' } })
  expect(screen.getByText('Unsaved changes')).toBeVisible()
  fireEvent.change(name, { target: { value: 'Local' } })
  await act(async () => {})
  expect(screen.queryByText('This flow no longer exists.')).toBeNull()
  expect(screen.queryByText(/deleted elsewhere/)).toBeNull()
  expect(screen.getByText('Saved')).toBeVisible()
  expect(screen.getByDisplayValue('Local')).toBeVisible()
  expect(screen.queryByRole('button', { name: 'More' })).toBeNull()
})

it.each(['save', 'restore'])('retains confirmed deletion during a fresh probe (%s)', async action => {
  edit()
  remove()
  await waitFor(() => expect(button('Save as a new flow')).toBeEnabled(), { timeout: 2500 })
  let resolve!: (value: Flow) => void
  rpc.handlers[METHODS.FLOW_GET] = () => new Promise<Flow>(finish => { resolve = finish })
  await act(() => syncLibrary(node))
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
  expect(screen.getByText(/deleted elsewhere/)).toBeVisible()
  expect(screen.queryByRole('button', { name: 'Save' })).toBeNull()
  if (action === 'restore') {
    await act(async () => resolve(remote))
    expect(screen.queryByText(/deleted elsewhere/)).toBeNull()
    expect(screen.getByText(/changed elsewhere/)).toBeVisible()
    expect(button('Save')).toBeEnabled()
    expect(screen.getByDisplayValue('Local')).toBeVisible()
    return
  }
  rpc.handlers[METHODS.FLOW_PUT] = params => ({ ...original, ...(params as { flow: Flow }).flow })
  fireEvent.click(button('Save as a new flow'))
  expect(await screen.findByText('Saved')).toBeVisible()
  const put = rpc.calls.find(c => c.method === METHODS.FLOW_PUT)?.params
  expect(put).toMatchObject({ flow: { id: expect.stringMatching(/^[a-f0-9-]{36}$/), name: 'Local' } })
  expect(put).not.toHaveProperty('if_updated_ms')
  await act(async () => resolve(remote))
  expect(screen.getByDisplayValue('Local')).toBeVisible()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(2)
})
