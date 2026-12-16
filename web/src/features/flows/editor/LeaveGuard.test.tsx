import { createBrowserHistory, createRootRoute, createRoute, createRouter, RouterProvider, useParams } from '@tanstack/react-router'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { METHODS, type Flow } from '@/protocol'
import { builtinFlow, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNewFlow } from '../library/actions'
import { forgetLibrary, onFlowChanged, pending, seed } from '../library/store'
import { Editor } from './EditorPage'

const node = 'n'.repeat(32)
const path = '/flows/nnnnnnnn/'
const flow = builtinFlow({ id: 'saved', builtin: false, name: 'Original', updated_ms: 1,
  roles: { writer: {} }, body: [{ kind: 'agent', id: 'write', role: 'writer', prompt: 'Write' }] })
const unloadBlocked = () => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }))
const button = (name: string | RegExp) => screen.getByRole('button', { name })
const openStep = async () => fireEvent.click(await screen.findByRole('button', { name: /^Agent step/ }))
let history: ReturnType<typeof createBrowserHistory>
let rpc: FakeRpc

afterEach(() => {
  history.destroy()
  window.history.replaceState(null, '', '/')
  forgetLibrary()
  setRpc(null)
})

function OtherPage() {
  const create = useNewFlow()
  return <button onClick={() => create(node, flow)}>Start copy</button>
}

async function mount(source: 'saved' | 'blank' | 'copy' | 'draft' | 'other') {
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers[METHODS.FLOW_GET] = () => flow
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [], warnings: [], bounds: flow.bounds })
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } })
  useNodes.setState({ order: [node], byId: { [node]: nodeEntry({ id: node, info }) } })
  if (source === 'draft' || source === 'copy') seed(node, flow, source === 'draft')

  const id = source === 'saved' ? 'saved' : 'new'
  window.history.replaceState(null, '', source === 'other' ? '/other' : path + id)
  history = createBrowserHistory()
  const root = createRootRoute()
  const route = createRoute({ getParentRoute: () => root, path: '/flows/$node/$flow', component: function Edit() {
    const id = useParams({ strict: false }).flow!
    return <Editor key={id} id={id} node={node} online />
  } })
  const exit = createRoute({ getParentRoute: () => root, path: '/exit', component: () => <p>Left editor</p> })
  const other = createRoute({ getParentRoute: () => root, path: '/other', component: OtherPage })
  const router = createRouter({ history, routeTree: root.addChildren([route, exit, other]) })
  render(<RouterProvider router={router} />)
  await act(() => router.load())
}

async function cancelExit() {
  act(() => history.push('/exit'))
  const dialog = await screen.findByRole('dialog', { name: /Discard your unsaved changes/ })
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(unloadBlocked()).toBe(true)
}

async function save() {
  await waitFor(() => expect(button('Save')).toBeEnabled(), { timeout: 2500 })
  fireEvent.click(button('Save'))
}

it.each(['saved', 'blank', 'copy', 'draft'] as const)('guards browser and in-app navigation for %s', async source => {
  await mount(source)
  const name = await screen.findByLabelText('Flow name')
  if (source === 'saved') {
    expect(unloadBlocked()).toBe(false)
    fireEvent.change(name, { target: { value: 'Changed' } })
    expect(screen.getByText('Unsaved changes')).toBeVisible()
  } else expect(screen.getByText('Not saved yet')).toBeVisible()
  expect(unloadBlocked()).toBe(source !== 'blank')
  if (source !== 'blank') {
    await cancelExit()
    expect(name).toBeVisible()
  }
  act(() => history.push('/exit'))
  if (source !== 'blank') fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Discard and leave' }))
  expect(await screen.findByText('Left editor')).toBeVisible()
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(unloadBlocked()).toBe(false)
})

it('guards an edited blank flow until saving replaces the URL and clears both guards', async () => {
  await mount('blank')
  fireEvent.change(await screen.findByLabelText('Flow name'), { target: { value: 'New name' } })
  fireEvent.change(screen.getByLabelText('Instructions'), { target: { value: 'Write' } })
  expect(screen.getByText('Not saved yet')).toBeVisible()
  expect(unloadBlocked()).toBe(true)
  await cancelExit()
  let saved!: Flow
  rpc.handlers[METHODS.FLOW_PUT] = params => {
    saved = { ...(params as { flow: Flow }).flow, bounds: flow.bounds, created_ms: 1, updated_ms: 1 }
    return saved
  }
  rpc.handlers[METHODS.FLOW_GET] = () => saved
  const replace = vi.spyOn(history, 'replace')
  await save()
  expect(await screen.findByText('Saved')).toBeVisible()
  expect(saved.id).toMatch(/^[a-f0-9-]{36}$/)
  expect(replace).toHaveBeenCalledWith(path + saved.id, expect.anything(), { ignoreBlocker: true })
  expect(history.location.pathname).toBe(path + saved.id)
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(unloadBlocked()).toBe(false)
  act(() => history.push('/exit'))
  expect(await screen.findByText('Left editor')).toBeVisible()
})

it('replaces the deleted flow route with the recovered flow id', async () => {
  await mount('saved')
  await openStep()
  fireEvent.change(await screen.findByLabelText('Instructions'), { target: { value: 'Recovered work' } })
  act(() => onFlowChanged(node, { id: 'saved', deleted: true }))
  let recovered!: Flow
  rpc.handlers[METHODS.FLOW_PUT] = params => {
    recovered = { ...(params as { flow: Flow }).flow, bounds: flow.bounds, created_ms: 1, updated_ms: 2 }
    return recovered
  }
  rpc.handlers[METHODS.FLOW_GET] = () => recovered
  const replace = vi.spyOn(history, 'replace')
  await waitFor(() => expect(button('Save as a new flow')).toBeEnabled(), { timeout: 2500 })
  fireEvent.click(button('Save as a new flow'))
  await waitFor(() => expect(history.location.pathname).toBe(path + recovered.id))
  expect(recovered.id).toMatch(/^[a-f0-9-]{36}$/)
  expect(replace).toHaveBeenCalledWith(path + recovered.id, expect.anything(), { ignoreBlocker: true })
  // 换了地址，编辑器按新的流程重新打开，卡片是收着的。
  await openStep()
  expect(await screen.findByDisplayValue('Recovered work')).toBeVisible()
  expect(await screen.findByText('Saved')).toBeVisible()
  expect(unloadBlocked()).toBe(false)
})

it('keeps both guards and the unsaved status after a failed save', async () => {
  await mount('saved')
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw rpcError('forbidden') }
  fireEvent.change(await screen.findByLabelText('Flow name'), { target: { value: 'Local' } })
  await save()
  expect(await screen.findByRole('alert')).toHaveTextContent(/cannot change flows/)
  expect(screen.getByText('Unsaved changes')).toBeVisible()
  await cancelExit()
  expect(screen.getByDisplayValue('Local')).toBeVisible()
})

it('resets status and guards after accepting the remote version', async () => {
  await mount('saved')
  fireEvent.change(await screen.findByLabelText('Flow name'), { target: { value: 'Local' } })
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw new RpcCallError('rpc', '', { code: -1, message: '', data: { code: 'invalid', reason: 'changed', updated_ms: 4 } }) }
  await save()
  expect(await screen.findByRole('alert')).toHaveTextContent(/changed elsewhere/)
  expect(unloadBlocked()).toBe(true)
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, name: 'Remote', updated_ms: 4 })
  fireEvent.click(button(/View the current version/))
  expect(await screen.findByDisplayValue('Remote')).toBeVisible()
  expect(screen.getByText('Saved')).toBeVisible()
  expect(unloadBlocked()).toBe(false)
  act(() => history.push('/exit'))
  expect(await screen.findByText('Left editor')).toBeVisible()
})

it('copies the current unsaved definition without asking to discard it', async () => {
  const user = userEvent.setup()
  await mount('saved')
  await openStep()
  fireEvent.change(await screen.findByLabelText('Instructions'), { target: { value: 'In progress' } })
  expect(unloadBlocked()).toBe(true)
  // 编辑器顶上的「更多」菜单；步骤表单里折起来的「更多」也叫这个名字
  await user.click(screen.getAllByRole('button', { name: 'More' }).find(b => b.getAttribute('aria-haspopup') === 'menu')!)
  await user.click(await screen.findByRole('menuitem', { name: 'Make a copy' }))
  expect(await screen.findByDisplayValue('Original (copy)')).toBeVisible()
  await openStep()
  expect(screen.getByLabelText('Instructions')).toHaveValue('In progress')
  expect(history.location.pathname).toBe(path + 'new')
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(pending(node)).toBeUndefined()
  expect(unloadBlocked()).toBe(true)
})

it('never hands a cancelled copy to a later blank editor', async () => {
  await mount('other')
  const blocked = vi.fn(() => true)
  const stop = history.block({ blockerFn: blocked })
  await userEvent.setup().click(button('Start copy'))
  expect(blocked).toHaveBeenCalled()
  expect(pending(node)).toBeUndefined()
  stop()
  act(() => history.push(path + 'new'))
  expect(await screen.findByLabelText('Flow name')).toHaveValue('')
  expect(screen.getByLabelText('Instructions')).toHaveValue('')
  expect(unloadBlocked()).toBe(false)
})
