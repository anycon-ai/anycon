import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type Flow, type FlowValidateResult } from '@/protocol'
import { builtinFlow, mockAgent, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { forgetLibrary, onFlowChanged, seed } from '../library/store'
import { EditorPage } from './EditorPage'
import { Outline } from './Outline'
import { rows } from '../model/outline'
import { chooseOption, optionsOf, waitForOption } from '@/test/select'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async orig => ({
  ...(await import('@/test/routerMock')).mockRouter(await orig<object>(), navigate),
  useBlocker: () => ({ status: 'idle' }),
}))

const node = 'n'.repeat(32)
const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true } })
const flow = builtinFlow({ builtin: false, id: 'saved', updated_ms: 2, name: 'Original', roles: { writer: {} },
  body: [{ kind: 'agent', id: 'write', role: 'writer', prompt: 'Write' }] })
const valid = { errors: [], warnings: [], bounds: { max_dispatches: 2, max_parallel: 1, max_judge_calls: 3 } }
let rpc: FakeRpc
beforeEach(() => {
  navigate.mockReset()
  forgetLibrary()
  useNodes.setState({ order: [node], byId: { [node]: nodeEntry({ id: node, info, agents: [mockAgent()] }) } })
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers[METHODS.FLOW_GET] = () => flow
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => valid
})
afterEach(() => setRpc(null))
const button = (name: string | RegExp) => screen.getByRole('button', { name })
const edit = (input: HTMLElement, value: string) => fireEvent.change(input, { target: { value } })
const puts = () => rpc.calls.filter(c => c.method === METHODS.FLOW_PUT).map(c => c.params)
const check = () => waitFor(() => expect(button('Save')).toBeEnabled(), { timeout: 2500 })
/** 打开第一张 agent 步骤的卡片（没有标题的步骤按种类命名）。 */
const openStep = async () => fireEvent.click(await screen.findByRole('button', { name: /^Agent step/ }))
const openRole = async (name = 'Role 1') => fireEvent.click(await screen.findByRole('button', { name: new RegExp('^' + name) }))

it('discards old validation, shows inline errors and saves using the read version', async () => {
  let first!: (result: FlowValidateResult) => void
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => new Promise<FlowValidateResult>(resolve => { first = resolve })
  rpc.handlers[METHODS.FLOW_PUT] = () => flow
  render(<EditorPage node={node} id="saved" />)
  await openStep()
  const input = await screen.findByLabelText('Instructions')
  expect(button('Save')).toBeDisabled()
  expect(rpc.methods().filter(m => m === METHODS.FLOW_GET)).toHaveLength(1)
  edit(input, 'edited')
  edit(input, 'again')
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_VALIDATE))
  expect(rpc.methods().filter(m => m === METHODS.FLOW_VALIDATE)).toHaveLength(1)
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [{ node: 'write', field: 'prompt', code: 'field' }], warnings: [] })
  edit(input, '')
  // 空着的必填项写缺什么，不标红；行上和底部那一条都是「待填写」。
  await screen.findByText('No instructions yet')
  await act(async () => first(valid))
  expect(button('Save')).toBeDisabled()
  expect(input).toHaveAttribute('aria-invalid', 'false')
  expect(button(/^Agent step/)).toHaveTextContent('To fill in · No instructions yet')
  expect(screen.getByText('1 to fill in')).toBeVisible()
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => valid
  edit(input, 'revised')
  await check()
  expect(screen.getByText(/Up to 3 judgment/)).toBeVisible()
  fireEvent.click(button('Save'))
  await waitFor(() => expect(puts()).toEqual([{ if_updated_ms: 2, flow: expect.objectContaining({ body: [expect.objectContaining({ prompt: 'revised' })] }) }]))
})

it.each(['overwrite', 'reload'])('keeps edits across a foreign write and supports %s', async action => {
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw new RpcCallError('rpc', '', { code: -1, message: '', data: { code: 'invalid', reason: 'changed', updated_ms: 8 } }) }
  render(<EditorPage node={node} id="saved" />)
  edit(await screen.findByLabelText('Flow name'), 'Mine')
  const latest = { ...flow, name: 'Theirs', updated_ms: 8, created_ms: 1, id: 'saved', builtin: false, bounds: valid.bounds }
  rpc.handlers[METHODS.FLOW_GET] = () => latest
  act(() => onFlowChanged(node, { id: 'saved', flow: latest, deleted: false }))
  expect(await screen.findByText(/changed elsewhere/)).toBeVisible()
  expect(screen.getByDisplayValue('Mine')).toBeVisible()
  await check()
  fireEvent.click(button('Save'))
  const overwrite = await screen.findByRole('button', { name: /Overwrite/ })
  if (action === 'overwrite') {
    rpc.handlers[METHODS.FLOW_PUT] = () => ({ ...latest, name: 'Mine' })
    fireEvent.click(overwrite)
    await waitFor(() => expect(puts()[1]).toMatchObject({ if_updated_ms: 8, flow: { name: 'Mine' } }))
  } else {
    fireEvent.click(button(/View the current/))
    expect(await screen.findByDisplayValue('Theirs')).toBeVisible()
    expect(puts()).toHaveLength(1)
  }
})

it('reuses the UUID after failure, does not send a version and replaces new', async () => {
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw new RpcCallError('timeout', '') }
  render(<EditorPage node={node} id="new" />)
  edit(screen.getByLabelText('Flow name'), 'Write')
  edit(screen.getByLabelText('Instructions'), 'Go')
  await check()
  fireEvent.click(button('Save'))
  await screen.findByRole('alert')
  rpc.handlers[METHODS.FLOW_PUT] = () => flow
  fireEvent.click(button('Save'))
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ replace: true, params: { node: 'nnnnnnnn', flow: expect.stringMatching(/^[a-f0-9-]{36}$/) } })))
  expect(puts()[0]).toEqual(puts()[1])
  expect(puts()[0]).not.toHaveProperty('if_updated_ms')
})

it.each([builtinFlow(), { ...flow, format: 2 }, { ...flow, body: [{ kind: 'future' }] }])('opens templates and future steps read-only', async definition => {
  rpc.handlers[METHODS.FLOW_GET] = () => definition
  render(<EditorPage node={node} id="saved" />)
  if (definition.builtin) {
    // 内置模板的名字是标题文字，不是置灰的输入框；页首横幅给出「复制一份来修改」。
    expect(await screen.findByRole('heading', { level: 2, name: 'Plan, build, review' })).toBeVisible()
    expect(screen.queryByLabelText('Flow name')).toBeNull()
    expect(screen.getByText(/You can pick this one directly when you dispatch/)).toBeVisible()
    expect(button('Make a copy to edit')).toBeEnabled()
  } else expect(await screen.findByLabelText('Flow name')).toHaveAttribute('readonly')
  expect(screen.queryByRole('button', { name: 'Save' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Add step' })).toBeNull()
  // 只读的流程照样能展开看，控件禁用。
  const row = document.querySelector<HTMLButtonElement>('ol button[aria-expanded]')
  if (!row) return
  fireEvent.click(row)
  expect(row).toHaveAttribute('aria-expanded', 'true')
  expect(within(document.getElementById(row.getAttribute('aria-controls')!)!).getByLabelText('Step title')).toBeDisabled()
})

function Editable({ initial = flow }: { initial?: Flow }) {
  const [value, set] = useState(initial)
  return <>
    <Outline flow={value} change={set} locked={false} online node={node} issues={[]} fresh={false} />
    <output>{rows(value.body).map(r => r.step.id + '/' + r.parents.length).join(' ')}</output>
  </>
}

it.each([['Loop', 'loop'], ['For each', 'map'], ['Branch', 'choice']])('adds %s and moves a step through it with the keyboard', async (label, id) => {
  const user = userEvent.setup()
  render(<Editable />)
  await user.click(button('Add step'))
  if (id !== 'loop') {
    screen.getByRole('menuitem', { name: 'More' }).focus()
    await user.keyboard('{ArrowRight}')
    const option = await screen.findByRole('menuitem', { name: label })
    option.focus()
    await user.keyboard('{Enter}')
  } else await user.click(screen.getByRole('menuitem', { name: label }))
  expect(screen.getByRole('status')).toHaveTextContent('write/0 ' + id + '/0')
  const row = () => button(/^Agent step/)
  await user.click(row())
  fireEvent.keyDown(row(), { key: 'ArrowDown', altKey: true })
  expect(screen.getByRole('status')).toHaveTextContent(id + '/0 write/1')
  expect(row()).toHaveAttribute('aria-expanded', 'true')
  expect(screen.getByLabelText('Instructions')).toHaveValue('Write')
  fireEvent.keyDown(row(), { key: 'ArrowUp', altKey: true })
  expect(screen.getByRole('status')).toHaveTextContent('write/0 ' + id + '/0')
  expect(row()).toHaveAttribute('aria-expanded', 'true')
  expect(screen.getByLabelText('Instructions')).toHaveValue('Write')
  fireEvent.keyDown(row(), { key: 'ArrowUp', altKey: true })
  expect(row()).toHaveAttribute('aria-expanded', 'true')
  expect(screen.getByRole('status')).toHaveTextContent('write/0 ' + id + '/0')
  await waitFor(() => expect(row()).toHaveFocus())
})

it('restricts enum comparisons and switches to a number input for numeric fields', async () => {
  render(<Editable initial={{ ...flow, body: [
    { kind: 'loop', id: 'loop', max: 2, until: { all: [] }, body: [
      { kind: 'check', id: 'test', name: 'test' },
      { kind: 'agent', role: 'writer', id: 'score', prompt: 'read', outputs: { n: { type: 'number' }, text: { type: 'text' } } },
    ] },
  ] }} />)
  fireEvent.click(button(/^Loop/))
  fireEvent.click(button('Add comparison'))
  const select = screen.getByLabelText('Step and field')
  expect((await optionsOf(userEvent, select)).some((o) => /text/.test(o.label))).toBe(false)
  await chooseOption(userEvent, select, JSON.stringify({ step: 'test', field: 'result' }))
  expect(await optionsOf(userEvent, screen.getByLabelText('Comparison'))).toHaveLength(2)
  expect(screen.getByLabelText('Value')).toHaveAttribute('data-value', 'pass')
  await chooseOption(userEvent, select, JSON.stringify({ step: 'score', field: 'n' }))
  expect(await optionsOf(userEvent, screen.getByLabelText('Comparison'))).toHaveLength(6)
  expect(screen.getByRole('spinbutton', { name: 'Value' })).toBeVisible()
})

it('refreshes clean editors and removes a deleted definition', async () => {
  render(<EditorPage node={node} id="saved" />)
  await screen.findByDisplayValue('Original')
  const remote = { ...flow, name: 'Theirs', id: 'saved', updated_ms: 6, created_ms: 1, builtin: false, bounds: valid.bounds }
  rpc.handlers[METHODS.FLOW_GET] = () => remote
  act(() => onFlowChanged(node, { id: 'saved', deleted: false, flow: remote }))
  expect(await screen.findByDisplayValue('Theirs')).toBeVisible()
  act(() => onFlowChanged(node, { id: 'saved', deleted: true }))
  expect(await screen.findByText(/This flow no longer exists/)).toBeVisible()
  expect(screen.queryByLabelText('Instructions')).toBeNull()
})

it('waits for a connection to validate edits, then shows nested output issues from put', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, body: [{ ...flow.body[0], outputs: { tasks: { type: 'list', fields: ['task'], max_items: 3 } } }] })
  rpc.handlers[METHODS.FLOW_PUT] = () => { throw new RpcCallError('rpc', '', { code: -1, message: '', data: {
    code: 'invalid', field: 'flow', issues: [{ node: 'write', field: 'outputs.tasks.max_items', code: 'field' }],
  } }) }
  render(<EditorPage node={node} id="saved" />)
  const name = await screen.findByLabelText('Flow name')
  act(() => useNodes.getState().patch(node, { conn: 'peer_offline' }))
  edit(name, 'Edited offline')
  expect(screen.getByText(/Connect to the node/)).toBeVisible()
  expect(button('Save')).toBeDisabled()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_VALIDATE)
  act(() => useNodes.getState().patch(node, { conn: 'ready' }))
  await check()
  fireEvent.click(button('Save'))
  await waitFor(() => expect(button(/^Agent step/)).toHaveTextContent('Needs changes'))
  expect(screen.getByText('1 to fix')).toBeVisible()
  await openStep()
  // 出错的字段在「更多」里：展开卡片时「更多」也是展开的。
  expect(screen.getByText(/Check the required/)).toBeVisible()
  expect(screen.getByDisplayValue('3')).toHaveAttribute('aria-invalid', 'true')
  expect(screen.getByDisplayValue('3')).toBeVisible()
  expect(button('Save')).toBeDisabled()
})

it('inserts a review and sends the approved list to the map', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, body: [
    { ...flow.body[0], outputs: { jobs: { type: 'list', fields: ['job'], max_items: 3 } } },
    { id: 'm', kind: 'map', max: 3, over: { step: 'write', field: 'jobs' }, body: [] },
  ], warnings: [{ node: 'm', field: 'over', code: 'ungated_map' }] })
  render(<EditorPage node={node} id="saved" />)
  const row = await screen.findByRole('button', { name: /^For each/ })
  const warning = /An agent wrote this list/
  expect(row.closest('li')).toHaveTextContent(warning)
  expect(within(row.closest('li')!).getByRole('button', { name: /Add a review/ })).toBeEnabled()
  fireEvent.click(row)
  const panel = within(screen.getByRole('group', { name: 'For each' }))
  expect(panel.getByText(warning)).toBeVisible()
  fireEvent.click(panel.getByRole('button', { name: /Add a review/ }))
  await check()
  const body = (rpc.calls.find(c => c.method === METHODS.FLOW_VALIDATE)?.params as { flow: Flow }).flow.body
  expect(body[1]).toMatchObject({ kind: 'gate', form: 'review', of: { step: 'write', field: 'jobs' } })
  expect(body[2]).toMatchObject({ kind: 'map', over: { step: 'gate', field: 'approved' } })
})

it('edits in place on a phone too, without a sheet', async () => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }))
  try {
    const user = userEvent.setup()
    render(<Editable />)
    const row = button(/^Agent step/)
    await user.click(row)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(within(screen.getByRole('group', { name: 'Agent step' })).getByLabelText('Instructions')).toBeVisible()
    await user.click(button('Collapse'))
    await waitFor(() => expect(row).toHaveFocus())
  } finally { vi.unstubAllGlobals() }
})

it('focuses the name of a blank flow and only flags it after leaving the field', async () => {
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [{ code: 'field', field: 'name' }, { code: 'field', node: 'agent', field: 'prompt' }], warnings: [] })
  render(<EditorPage node={node} id="new" />)
  const name = screen.getByLabelText('Flow name')
  await waitFor(() => expect(name).toHaveFocus())
  expect(name).toHaveAttribute('placeholder', expect.stringContaining('Plan'))
  await screen.findByText('2 to fill in', {}, { timeout: 2500 })
  expect(name).toHaveAttribute('aria-invalid', 'false')
  expect(screen.queryByText('Enter 1–80 characters.')).toBeNull()
  // 空白的新流程直接打开第一步。
  expect(screen.getByLabelText('Instructions')).toBeVisible()
  fireEvent.blur(name)
  expect(screen.getByText('Enter 1–80 characters.')).toBeVisible()
  expect(name).toHaveAttribute('aria-invalid', 'true')
  expect(screen.getByText('No flow name yet')).toBeVisible()
})

it('generates role and step identifiers once and keeps the role reference', async () => {
  render(<EditorPage node={node} id="new" />)
  edit(screen.getByLabelText('Flow name'), 'Draft')
  await openRole()
  const label = screen.getByLabelText('Display name')
  edit(label, 'QA Reviewer')
  fireEvent.blur(label)
  const title = screen.getByLabelText('Step title')
  edit(title, 'Read patch')
  fireEvent.blur(title)
  edit(title, 'Review changes')
  fireEvent.blur(title)
  edit(screen.getByLabelText('Instructions'), 'Check the patch')
  await check()
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_VALIDATE)?.params).toMatchObject({
    flow: { roles: { qa_reviewer: { label: 'QA Reviewer' } }, body: [{ role: 'qa_reviewer', id: 'read_patch', title: 'Review changes' }] },
  })
})

it('keeps a saved local agent and its settings selectable while the agent is in error', async () => {
  useNodes.getState().setAgents(node, [
    mockAgent({ id: 'a@m1', label: 'Alpha', host: { name: 'Mac', node_id: 'm1' } }),
    mockAgent({ status: 'error' }),
    mockAgent({ id: 'disabled', label: 'Disabled', enabled: false }),
  ], 'local')
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...flow, roles: {
    writer: { agent: 'mock', model: 'mock-large', thinking: 'high', mode: 'plan' },
  } })
  render(<EditorPage node={node} id="saved" />)
  expect(await screen.findByRole('button', { name: /^Role 1/ })).toHaveTextContent('Mock · Mock Large · Thinking high')
  await openRole()
  const picker = await screen.findByRole('combobox', { name: 'Agent' })
  expect((await optionsOf(userEvent, picker)).map(o => o.value)).toEqual(['', 'mock', 'disabled', 'a@m1'])
  expect(picker).toHaveTextContent(/^Mock$/)
  expect(screen.getByRole('combobox', { name: 'Model' })).toHaveTextContent(/^Mock Large$/)
  expect(screen.getByRole('combobox', { name: 'Thinking level' })).toHaveTextContent(/^high$/)
  expect(screen.getByRole('combobox', { name: 'Permission mode' })).toHaveTextContent(/^Plan$/)
  for (const [select, name] of [['Model', 'Mock Small'], ['Thinking level', 'low'], ['Permission mode', 'Ask']] as const) {
    expect((await waitForOption(userEvent, screen.getByRole('combobox', { name: select }), name)).disabled).toBe(false)
  }
  const user = userEvent.setup()
  await chooseOption(user, picker, 'disabled')
  expect(picker).toHaveAttribute('data-value', 'disabled')
  await chooseOption(user, picker, 'mock')
  expect(picker).toHaveAttribute('data-value', 'mock')
})

it('offers mirrored roles, explains unavailable agents and saves the chosen mirror', async () => {
  const host = { name: 'Mac', node_id: 'm1' }
  useNodes.getState().setAgents(node, [
    mockAgent({ id: 'a@m1', label: 'Alpha · Mac', host, models: [{ id: 'fast', label: 'Fast\u202eModel' }] }),
    mockAgent({ id: 'b@m1', label: 'Beta', host, status: 'error', issue: { code: 'host_offline', message: 'offline' } }),
  ], 'mirrors')
  rpc.handlers[METHODS.FLOW_PUT] = () => flow
  render(<EditorPage node={node} id="saved" />)
  expect(await screen.findByRole('button', { name: /^Role 1/ })).toHaveTextContent('Choose when starting')
  await openRole()
  const picker = await screen.findByRole('combobox', { name: 'Agent' })
  expect(picker).toHaveAttribute('data-value', '')
  expect((await waitForOption(userEvent, picker, /Beta.*Mac.*Mirror.*offline/)).disabled).toBe(true)
  await chooseOption(userEvent, picker, 'Alpha · Mac · Mirror')
  expect((await waitForOption(userEvent, screen.getByRole('combobox', { name: 'Model' }), 'Fast Model')).value).toBe('fast')
  await check()
  fireEvent.click(button('Save'))
  await waitFor(() => expect(puts()[0]).toMatchObject({ flow: { roles: { writer: { agent: 'a@m1' } } } }))
})

// 每种情况：读到的定义（新流程是 undefined，复制和起草先放进 seed）、路由里的 id、面包屑的名字、标记。
type Identity = [string, () => Flow | undefined, string, string, string | null]
it.each<Identity>([
  ['a built-in template', () => builtinFlow(), 'saved', 'Plan, build, review', 'Built-in template · read-only'],
  ['a saved flow', () => flow, 'saved', 'Original', null],
  ['a blank new flow', () => undefined, 'new', 'Untitled flow', 'Not saved yet'],
  ['a copy', () => { seed(node, { ...flow, id: 'copy', name: 'Original (copy)' }, false, 'Original'); return undefined }, 'new', 'Original (copy)', 'Copied from “Original”'],
  ['a draft', () => { seed(node, { ...flow, id: 'draft', name: 'Drafted' }, true); return undefined }, 'new', 'Drafted', 'Drafted from a description'],
])('names %s in the breadcrumb and marks where it came from', async (_, prepare, id, name, mark) => {
  const value = prepare()
  if (value) rpc.handlers[METHODS.FLOW_GET] = () => value
  render(<EditorPage node={node} id={id} />)
  expect(await screen.findByRole('heading', { level: 1, name })).toBeVisible()
  if (mark) expect(screen.getByTestId('flow-mark')).toHaveTextContent(mark)
  else expect(screen.queryByTestId('flow-mark')).toBeNull()
})
