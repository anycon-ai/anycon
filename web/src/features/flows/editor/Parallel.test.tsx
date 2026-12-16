import { useState } from 'react'
import { fireEvent, render, screen, within, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { chooseOption } from '@/test/select'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import type { Flow, FlowNode } from '@/protocol'
import { METHODS } from '@/protocol'
import { builtinFlow, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { Outline } from './Outline'
import { EditorPage } from './EditorPage'
import { forgetLibrary } from '../library/store'

vi.mock('@tanstack/react-router', async orig => ({
  ...(await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn()),
  useBlocker: () => ({ status: 'idle' }),
}))

const N = 'n'.repeat(32)
const p: FlowNode = { kind: 'parallel', id: 'p', branches: [{ title: 'UI', body: [] }, { body: [] }] }
const definition = (body: FlowNode[]) => builtinFlow({ id: 'mine', builtin: false, name: 'Together', roles: { writer: {}, reviewer: {} }, body })
let rpc: FakeRpc
beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  forgetLibrary()
  useNodes.setState({ order: [N], byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true, flow_parallel: true } }) }) } })
})
afterEach(() => setRpc(null))

function Editable({ body }: { body: FlowNode[] }) {
  const [flow, change] = useState<Flow>(() => definition(body))
  return <><Outline flow={flow} change={change} locked={false} online node={N} issues={[]} fresh={false} /><output data-testid="definition">{JSON.stringify(flow.body)}</output></>
}
const button = (name: string | RegExp) => screen.getByRole('button', { name })
const edit = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } })
const choose = (label: string, value: string) => chooseOption(userEvent, screen.getByLabelText(label), value)
const open = (name: RegExp) => fireEvent.click(screen.getByRole('button', { name }))
const saved = () => JSON.parse(screen.getByTestId('definition').textContent ?? '[]') as FlowNode[]
async function action(name: string, action: string) {
  const user = userEvent.setup()
  await user.click(button('Actions for ' + name))
  await user.click(await screen.findByRole('menuitem', { name: action }))
}

it('offers Parallel under More, creates two parts and selects its form immediately', async () => {
  const user = userEvent.setup()
  render(<Editable body={[]} />)
  await user.click(button('Add step'))
  screen.getByRole('menuitem', { name: 'More' }).focus()
  await user.keyboard('{ArrowRight}')
  const option = await screen.findByRole('menuitem', { name: 'Parallel' })
  option.focus()
  await user.keyboard('{Enter}')
  expect(button(/^Parallel/)).toHaveAttribute('aria-expanded', 'true')
  expect(saved()).toEqual([{ kind: 'parallel', id: 'parallel', branches: [{ body: [] }, { body: [] }] }])
  expect(screen.getByLabelText('When merging has conflicts')).toHaveAttribute('data-value', 'pause')
  expect(screen.getByText('Do together: 2 parts')).toBeVisible()
  expect(screen.getAllByRole('group').map(g => g.getAttribute('aria-label')).filter(Boolean)).toEqual(['Parallel', 'Part 1', 'Part 2'])
  expect(screen.queryByLabelText('Role')).toBeNull()
})

it('adds, reorders and deletes parallel parts, keeping at least two and at most eight', async () => {
  render(<Editable body={[p]} />)
  const parts = () => screen.getAllByRole('group').map(g => g.getAttribute('aria-label')).filter(Boolean)
  expect(screen.getByText('Part: UI')).toBeVisible()
  fireEvent.click(button('Add branch'))
  open(/^Part 3/)
  edit('Branch name 3', 'Tests')
  expect(button(/^Part: Tests/)).toHaveAttribute('aria-expanded', 'true')
  await action('Part: Tests', 'Move branch up')
  expect(parts()).toEqual(['Part: UI', 'Part: Tests', 'Part 3'])
  await action('Part: Tests', 'Move branch down')
  expect(parts()).toEqual(['Part: UI', 'Part 2', 'Part: Tests'])
  await action('Part: Tests', 'Delete branch')
  fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete' }))
  expect(parts()).toEqual(['Part: UI', 'Part 2'])
  await userEvent.setup().click(button('Actions for Part: UI'))
  expect(screen.getByRole('menuitem', { name: 'Delete branch' })).toHaveAttribute('aria-disabled', 'true')
  fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' })
  for (let i = 2; i < 8; ++i) fireEvent.click(button('Add branch'))
  expect(button('Add branch')).toBeDisabled()
})

it('edits resolver fields and defaults, then removes resolve when waiting is selected', async () => {
  render(<Editable body={[p]} />)
  open(/^Parallel/)
  await choose('When merging has conflicts', 'agent')
  expect(screen.getByLabelText('Role')).toHaveAttribute('data-value', 'writer')
  expect(screen.getByLabelText('Additional instructions (optional)')).toHaveValue('')
  expect(screen.getByLabelText('Retries if resolving fails')).toHaveValue(0)
  await choose('Role', 'reviewer')
  edit('Additional instructions (optional)', '你')
  expect(screen.getByText('3 / 8192 bytes')).toBeVisible()
  edit('Retries if resolving fails', '3')
  expect(saved()[0]).toMatchObject({ resolve: { role: 'reviewer', prompt: '你', retries: 3 } })
  await choose('When merging has conflicts', 'pause')
  expect(screen.queryByLabelText('Role')).toBeNull()
  expect(saved()[0]).not.toHaveProperty('resolve')
})

it('moves a step into both parallel parts and back out with the keyboard', async () => {
  render(<Editable body={[{ kind: 'agent', id: 'work', role: 'writer', prompt: '' }, p]} />)
  const row = () => button(/^Agent step/)
  fireEvent.keyDown(row(), { key: 'ArrowDown', altKey: true })
  expect(saved()[0]).toMatchObject({ kind: 'parallel', branches: [{ body: [{ id: 'work' }] }, { body: [] }] })
  fireEvent.keyDown(row(), { key: 'ArrowDown', altKey: true })
  expect(saved()[0]).toMatchObject({ branches: [{ body: [] }, { body: [{ id: 'work' }] }] })
  fireEvent.keyDown(row(), { key: 'ArrowDown', altKey: true })
  expect(saved()).toMatchObject([{ kind: 'parallel' }, { id: 'work' }])
  fireEvent.keyDown(row(), { key: 'ArrowUp', altKey: true })
  fireEvent.keyDown(row(), { key: 'ArrowUp', altKey: true })
  fireEvent.keyDown(row(), { key: 'ArrowUp', altKey: true })
  expect(saved()).toMatchObject([{ id: 'work' }, { kind: 'parallel' }])
  await waitFor(() => expect(row()).toHaveFocus())
})

it('shows map concurrency default 1, resolve above 1 and clears it on returning to serial', async () => {
  render(<Editable body={[{ kind: 'map', id: 'each', body: [], max: 3, over: { step: 'list', field: 'items' } }]} />)
  open(/^For each/)
  expect(screen.getByLabelText('How many items at a time')).toHaveValue(1)
  expect(screen.queryByLabelText('When merging has conflicts')).toBeNull()
  edit('How many items at a time', '2')
  expect(screen.getByLabelText('When merging has conflicts')).toHaveAttribute('data-value', 'pause')
  expect(button(/^For each/).closest('li')).toHaveTextContent(', 2 at a time')
  await choose('When merging has conflicts', 'agent')
  edit('How many items at a time', '1')
  expect(screen.queryByLabelText('When merging has conflicts')).toBeNull()
  expect(saved()[0]).toHaveProperty('resolve')
  fireEvent.blur(screen.getByLabelText('How many items at a time'))
  expect(saved()[0]).not.toHaveProperty('resolve')
  expect(saved()[0]).not.toHaveProperty('parallel')
})

it('hides parallel inputs on a node without the capability', async () => {
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } }))
  render(<Editable body={[{ kind: 'map', id: 'each', body: [], max: 3, over: { step: 'list', field: 'items' } }]} />)
  open(/^For each/)
  expect(screen.getByLabelText('Step title')).toBeVisible()
  expect(screen.queryByLabelText('How many items at a time')).toBeNull()
  const user = userEvent.setup()
  await user.click(screen.getAllByRole('button', { name: 'Add step' }).at(-1)!)
  screen.getByRole('menuitem', { name: 'More' }).focus()
  await user.keyboard('{ArrowRight}')
  await screen.findByRole('menuitem', { name: 'For each' })
  expect(screen.queryByRole('menuitem', { name: 'Parallel' })).toBeNull()
})

it('opens parallel definitions read-only without the capability', async () => {
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } }))
  rpc.handlers[METHODS.FLOW_GET] = () => definition([p])
  render(<EditorPage node={N} id="mine" />)
  expect(await screen.findByLabelText('Flow name')).toHaveAttribute('readonly')
  expect(screen.queryByRole('button', { name: 'Save' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Add step' })).toBeNull()
  expect(screen.getByText(/This version cannot interpret part of this flow/)).toBeVisible()
})

it('renders fieldless parallel issues on their step and global issues with concurrent bounds', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...definition([p]), bounds: { max_dispatches: 6, max_parallel: 3 }, errors: [{ code: 'parallel_gate', node: 'p' }, { code: 'too_parallel' }] })
  render(<EditorPage node={N} id="mine" />)
  const block = await screen.findByRole('button', { name: /^Parallel/ })
  expect(block.parentElement).toHaveTextContent('Needs changes')
  expect(screen.getByText(/Too many steps run at once/)).toBeVisible()
  fireEvent.click(block)
  expect(screen.getByText(/Parallel parts cannot wait/)).toBeVisible()
  fireEvent.change(screen.getByLabelText('Flow name'), { target: { value: 'Updated' } })
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ bounds: { max_dispatches: 6, max_parallel: 3 }, errors: [], warnings: [] })
  await waitFor(() => expect(screen.getByText('Up to 3 sessions at a time')).toBeVisible(), { timeout: 2500 })
})

it('preserves conflict settings while clearing and retyping map concurrency', () => {
  render(<Editable body={[{ kind: 'map', id: 'each', body: [], max: 3, parallel: 2, resolve: { role: 'reviewer', prompt: 'Keep both changes', retries: 3 }, over: { step: 'list', field: 'items' } }]} />)
  open(/^For each/)
  edit('How many items at a time', '')
  fireEvent.blur(screen.getByLabelText('How many items at a time'))
  expect(saved()[0]).toMatchObject({ resolve: { role: 'reviewer', prompt: 'Keep both changes', retries: 3 } })
  edit('How many items at a time', '3')
  expect(screen.getByLabelText('Role')).toHaveAttribute('data-value', 'reviewer')
  expect(screen.getByLabelText('Additional instructions (optional)')).toHaveValue('Keep both changes')
  expect(screen.getByLabelText('Retries if resolving fails')).toHaveValue(3)
})

it('normalizes 1 to an omitted concurrency field after blur so 1 to 2 to 1 restores the definition', () => {
  const body: FlowNode[] = [{ kind: 'map', id: 'each', body: [], max: 3, over: { step: 'list', field: 'items' } }]
  render(<Editable body={body} />)
  open(/^For each/)
  edit('How many items at a time', '2')
  fireEvent.blur(screen.getByLabelText('How many items at a time'))
  edit('How many items at a time', '1')
  fireEvent.blur(screen.getByLabelText('How many items at a time'))
  expect(saved()).toEqual(body)
})

it('returns a serial map to Saved without blur and never sends an empty save after 1 to 2 to 1', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => definition([{ kind: 'map', id: 'each', body: [], max: 3, over: { step: 'list', field: 'items' } }])
  render(<EditorPage node={N} id="mine" />)
  fireEvent.click(await screen.findByRole('button', { name: /^For each/ }))
  const count = await screen.findByLabelText('How many items at a time')
  count.focus()
  fireEvent.change(count, { target: { value: '2' } })
  expect(screen.getByText('Unsaved changes')).toBeVisible()
  fireEvent.change(count, { target: { value: '1' } })
  expect(count).toHaveFocus()
  expect(screen.getByText('Saved')).toBeVisible()
  const save = screen.getByRole('button', { name: 'Save' })
  expect(save).toBeDisabled()
  fireEvent.click(save)
  expect(rpc.methods()).not.toContain(METHODS.FLOW_PUT)
  expect(screen.queryByText('Checking…')).toBeNull()
})

it.each([false, true])('validates and saves a serial map once, normalizing even without blur (mouse blur = %s)', async blur => {
  const source = definition([{ kind: 'map', id: 'each', body: [], max: 3, parallel: 2, resolve: { role: 'writer', prompt: 'Resolve', retries: 2 }, over: { step: 'list', field: 'items' } }])
  rpc.handlers[METHODS.FLOW_GET] = () => source
  rpc.handlers[METHODS.FLOW_VALIDATE] = params => {
    const { flow } = params as { flow: Flow }
    const map = flow.body[0]
    return map?.kind === 'map' && map.parallel === 1 && map.resolve
      ? { errors: [{ code: 'field', node: 'each', field: 'resolve' }], warnings: [] }
      : { errors: [], warnings: [], bounds: { max_dispatches: 3, max_parallel: 1 } }
  }
  rpc.handlers[METHODS.FLOW_PUT] = params => (params as { flow: Flow }).flow
  render(<EditorPage node={N} id="mine" />)
  fireEvent.click(await screen.findByRole('button', { name: /^For each/ }))
  const input = await screen.findByLabelText('How many items at a time')
  input.focus()
  fireEvent.change(input, { target: { value: '1' } })
  expect(input).toHaveFocus()
  const save = screen.getByRole('button', { name: 'Save' })
  await waitFor(() => expect(save).toBeEnabled(), { timeout: 2500 })
  const checked = (rpc.calls.find(c => c.method === METHODS.FLOW_VALIDATE)?.params as { flow: Flow }).flow.body[0]
  expect(checked).not.toHaveProperty('parallel')
  expect(checked).not.toHaveProperty('resolve')
  if (blur) await userEvent.setup().click(save)
  else fireEvent.click(save)
  await waitFor(() => expect(rpc.calls.filter(c => c.method === METHODS.FLOW_PUT)).toHaveLength(1))
  const put = (rpc.calls.find(c => c.method === METHODS.FLOW_PUT)?.params as { flow: Flow }).flow.body[0]
  expect(put).not.toHaveProperty('parallel')
  expect(put).not.toHaveProperty('resolve')
  expect(rpc.calls.filter(c => c.method === METHODS.FLOW_VALIDATE)).toHaveLength(1)
})

it('counts role usage from the normalized definition while keeping unblurred conflict settings', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => definition([{ kind: 'map', id: 'each', body: [], max: 3, parallel: 2, resolve: { role: 'reviewer', prompt: 'Keep both sides' }, over: { step: 'list', field: 'items' } }])
  render(<EditorPage node={N} id="mine" />)
  fireEvent.click(await screen.findByRole('button', { name: /^For each/ }))
  const count = await screen.findByLabelText('How many items at a time')
  fireEvent.click(screen.getByRole('button', { name: /^Role 2/ }))
  const reviewer = within(screen.getByRole('group', { name: 'Role 2' }))
  fireEvent.click(reviewer.getByText('More'))
  expect(reviewer.getByRole('button', { name: 'Delete role' })).toBeDisabled()
  count.focus()
  fireEvent.change(count, { target: { value: '1' } })
  expect(count).toHaveFocus()
  expect(reviewer.getByRole('button', { name: 'Delete role' })).toBeEnabled()
  expect(reviewer.queryByText('Used by For each')).toBeNull()
  fireEvent.change(count, { target: { value: '2' } })
  expect(screen.getByLabelText('Role')).toHaveAttribute('data-value', 'reviewer')
  expect(screen.getByLabelText('Additional instructions (optional)')).toHaveValue('Keep both sides')
  expect(reviewer.getByRole('button', { name: 'Delete role' })).toBeDisabled()
})
