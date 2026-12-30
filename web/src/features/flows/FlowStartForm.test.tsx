import type { ComponentProps } from 'react'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowStartParams } from '@/protocol'
import { builtinFlow, flowRun, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { chooseOption, optionsOf } from '@/test/select'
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

const pair = (roles: Record<string, { agent?: string; differ_from?: string; label?: string }>) => () => builtinFlow({ id: 'mine', roles, body: [], bounds: { max_dispatches: 2, max_parallel: 1 } })
const roles = { build: { label: 'Build' }, review: { label: 'Review', differ_from: 'build' } }

function agents(list: ReturnType<typeof mockAgent>[]) {
  useNodes.setState((s) => ({ byId: { [N]: { ...s.byId[N]!, agents: list } } }))
}

it('says when a role that should differ falls back to the same agent, only under that role', async () => {
  agents([mockAgent({ id: 'alpha', label: 'Alpha' })])
  rpc.handlers[METHODS.FLOW_GET] = pair(roles)
  open()
  expect(await screen.findByTestId('flow-same-agent-review')).toHaveTextContent('“Review” and “Build” use the same agent, so “Review” is not an independent party.')
  expect(screen.queryByTestId('flow-same-agent-build')).toBeNull()
})

it('follows the selection of either role', async () => {
  const user = userEvent.setup()
  agents([mockAgent({ id: 'alpha', label: 'Alpha' }), mockAgent({ id: 'beta', label: 'Beta' })])
  rpc.handlers[METHODS.FLOW_GET] = pair(roles)
  open()
  const review = await screen.findByRole('combobox', { name: 'Review agent' })
  expect(screen.queryByTestId('flow-same-agent-review')).toBeNull()
  await chooseOption(user, review, 'alpha')
  expect(screen.getByTestId('flow-same-agent-review')).toHaveAttribute('data-overlap', 'sameAgent')
  await chooseOption(user, screen.getByRole('combobox', { name: 'Build agent' }), 'beta')
  expect(screen.queryByTestId('flow-same-agent-review')).toBeNull()
})

it('names the same kind of agent on another node differently', async () => {
  const local = mockAgent({ id: 'claude', label: 'Claude' })
  const mirrored = mirroredAgent({ id: 'claude@m1' })
  agents([local, mirrored])
  rpc.handlers[METHODS.FLOW_GET] = pair({ build: { label: 'Build', agent: 'claude' }, review: { label: 'Review', agent: 'claude@m1', differ_from: 'build' } })
  open()
  expect(await screen.findByTestId('flow-same-agent-review')).toHaveTextContent('“Review” and “Build” use the same kind of agent on different nodes.')
})

it('says nothing for roles that need not differ', async () => {
  agents([mockAgent({ id: 'alpha', label: 'Alpha' })])
  rpc.handlers[METHODS.FLOW_GET] = pair({ build: { label: 'Build' }, review: { label: 'Review' } })
  open()
  await screen.findByRole('combobox', { name: 'Review agent' })
  expect(screen.queryByTestId('flow-same-agent-review')).toBeNull()
})

const previous = () => ({
  run: flowRun({
    flow_id: 'mine',
    roles: { build: { agent: 'beta', model: 'big', mode: 'auto', no_push: false }, review: { agent: 'alpha', model: null, mode: 'auto', no_push: true } },
    limits: { max_dispatches: 14 },
  }),
  flow: builtinFlow({ id: 'mine', roles, body: [], bounds: { max_dispatches: 74, max_parallel: 1 } }),
  execs: [],
  has_more: false,
})
const alpha = () => mockAgent({ id: 'alpha', label: 'Alpha', models: [{ id: 'small', label: 'Small' }] })
const beta = () => mockAgent({ id: 'beta', label: 'Beta', models: [{ id: 'big', label: 'Big' }] })

function openRework(flowId = 'mine') {
  const submit = vi.fn(async (_params: FlowStartParams, _name: string) => {})
  rpc.handlers[METHODS.FLOW_GET] = (p: unknown) => builtinFlow({ id: (p as { id: string }).id, roles, body: [], bounds: { max_dispatches: 74, max_parallel: 1 } })
  render(<FlowStartForm flowId={flowId} item={{ ...todoItem({ id: 't1' }), node_id: N, unsynced: false }} project="proj" worktreeReady busy={false} setBusy={vi.fn()} onClose={vi.fn()} rework={{ detail: previous(), params: { run_id: 'r1', sha: 'c'.repeat(40), note: 'x' }, submit, errorText: () => undefined }} />)
  return submit
}
const agentBox = (role: string) => screen.getByRole('combobox', { name: `${role} agent` })
const modelBox = (role: string) => screen.getByRole('combobox', { name: `${role} model` })
const limit = () => screen.getByRole('spinbutton', { name: 'Dispatch limit' })
const confirmAll = async (user: ReturnType<typeof userEvent.setup>) => {
  for (const box of screen.getAllByRole('checkbox')) await user.click(box)
}

it('fills a rework in from the previous run, asks for the push confirmation again and sends those values', async () => {
  const user = userEvent.setup()
  agents([alpha(), beta()])
  const submit = openRework()
  expect(await screen.findByTestId('flow-prefill')).toHaveTextContent('Agents, models and the dispatch limit are filled in from the previous run. You can change them.')
  expect(agentBox('Build')).toHaveAttribute('data-value', 'beta')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'big')
  expect(agentBox('Review')).toHaveAttribute('data-value', 'alpha')
  expect(limit()).toHaveValue(14)
  expect(screen.queryByRole('note')).toBeNull()
  for (const box of screen.getAllByRole('checkbox')) expect(box).not.toBeChecked()
  await confirmAll(user)
  expect(modelBox('Build')).toHaveAttribute('data-value', 'big')
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await waitFor(() => expect(submit).toHaveBeenCalled())
  expect(submit.mock.calls[0]![0]).toMatchObject({
    roles: { build: { agent: 'beta', model: 'big' }, review: { agent: 'alpha' } },
    limits: { max_dispatches: 14 },
  })
  expect(submit.mock.calls[0]![0].roles!.review!.model).toBeUndefined()
})

it('lets the user’s edits win over the prefill, and resets the model when the agent is switched', async () => {
  const user = userEvent.setup()
  agents([alpha(), beta()])
  openRework()
  await screen.findByTestId('flow-prefill')
  fireEvent.change(limit(), { target: { value: '9' } })
  await chooseOption(user, modelBox('Review'), 'small')
  expect(agentBox('Review')).toHaveAttribute('data-value', 'alpha')
  await chooseOption(user, agentBox('Build'), 'alpha')
  expect(modelBox('Build')).toHaveAttribute('data-value', '')
  expect(limit()).toHaveValue(9)
  expect(modelBox('Review')).toHaveAttribute('data-value', 'small')
})

it('says when the previous agent is not available, until the user picks one, and fills it in once it is', async () => {
  const user = userEvent.setup()
  agents([alpha(), mockAgent({ id: 'gamma', label: 'Gamma' }), { ...beta(), status: 'not_installed' }])
  openRework()
  const note = await screen.findByTestId('flow-prefill-agent-build')
  expect(note).toHaveTextContent('Beta from the previous run was not available, so Alpha is selected instead.')
  expect(note).toHaveAttribute('role', 'note')
  expect(screen.getByTestId('flow-same-agent-review')).toHaveAttribute('data-overlap', 'sameAgent')
  expect(modelBox('Build')).toHaveAttribute('data-value', '')
  expect(screen.getByTestId('flow-prefill')).toHaveTextContent('Some of the choices below are filled in from the previous run.')
  await chooseOption(user, agentBox('Build'), 'gamma')
  expect(screen.queryByTestId('flow-prefill-agent-build')).toBeNull()
  act(() => agents([alpha(), mockAgent({ id: 'gamma', label: 'Gamma' }), beta()]))
  expect(agentBox('Build')).toHaveAttribute('data-value', 'gamma')
})

it('prefills an agent that becomes ready after the form opened', async () => {
  agents([alpha(), { ...beta(), status: 'not_installed' }])
  openRework()
  await screen.findByTestId('flow-prefill-agent-build')
  act(() => agents([alpha(), beta()]))
  expect(agentBox('Build')).toHaveAttribute('data-value', 'beta')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'big')
  expect(screen.queryByTestId('flow-prefill-agent-build')).toBeNull()
})

it('says when the previous model is no longer offered', async () => {
  agents([alpha(), mockAgent({ id: 'beta', label: 'Beta', models: [{ id: 'other', label: 'Other' }] })])
  openRework()
  expect(await screen.findByTestId('flow-prefill-model-build')).toHaveTextContent('The model from the previous run (big) is no longer offered')
  expect(modelBox('Build')).toHaveAttribute('data-value', '')
  expect(agentBox('Build')).toHaveAttribute('data-value', 'beta')
})

it('starts from the defaults when another flow is selected in a rework', async () => {
  agents([alpha(), beta()])
  openRework('other')
  await screen.findByRole('combobox', { name: 'Build agent' })
  expect(agentBox('Build')).toHaveAttribute('data-value', 'alpha')
  expect(limit()).toHaveValue(74)
  expect(screen.queryByTestId('flow-prefill')).toBeNull()
})

// 定义给 Build 写了 agent 和模型
const declared = { build: { label: 'Build', agent: 'alpha', model: 'small' }, review: { label: 'Review' } }
const declaredFlow = () => builtinFlow({ id: 'mine', roles: declared, body: [], bounds: { max_dispatches: 74, max_parallel: 1 } })
const withModels = (id: string, ...models: string[]) => mockAgent({ id, label: id, models: models.map((m) => ({ id: m, label: m.toUpperCase() })), options: [{ id: 'no_push', label: 'No push', kind: 'bool', default: true }] })

function openDeclared(previous?: { agent: string; model?: string }) {
  const submit = vi.fn(async (_params: FlowStartParams, _name: string) => {})
  rpc.handlers[METHODS.FLOW_GET] = declaredFlow
  const used = previous && { ...previous, mode: 'auto', no_push: true }
  render(<FlowStartForm flowId="mine" item={{ ...todoItem({ id: 't1' }), node_id: N, unsynced: false }} project="proj" worktreeReady busy={false} setBusy={vi.fn()} onClose={vi.fn()} rework={used ? { detail: { run: flowRun({ flow_id: 'mine', roles: { build: used, review: { agent: 'alpha', mode: 'auto', no_push: true } }, limits: { max_dispatches: 74 } }), flow: declaredFlow(), execs: [], has_more: false }, params: { run_id: 'r1', sha: 'c'.repeat(40), note: 'x' }, submit, errorText: () => undefined } : undefined} />)
  return submit
}
const sentBuild = async (user: ReturnType<typeof userEvent.setup>, submit: ReturnType<typeof openDeclared>) => {
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await waitFor(() => expect(submit).toHaveBeenCalled())
  return submit.mock.calls[0]![0].roles!.build
}

it('falls back to the declared agent with its declared model when the previous agent is gone', async () => {
  const user = userEvent.setup()
  agents([withModels('alpha', 'small', 'large')])
  const submit = openDeclared({ agent: 'beta', model: 'big' })
  await screen.findByTestId('flow-prefill-agent-build')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'small')
  expect(await sentBuild(user, submit)).toMatchObject({ agent: 'alpha', model: 'small' })
})

it('selects the model named in the flow when the previous one is gone, and says which', async () => {
  const user = userEvent.setup()
  agents([withModels('alpha', 'small')])
  const submit = openDeclared({ agent: 'alpha', model: 'gone' })
  expect(await screen.findByTestId('flow-prefill-model-build')).toHaveTextContent('The model from the previous run (gone) is no longer offered, so the model named in the flow, SMALL, is selected.')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'small')
  expect(await sentBuild(user, submit)).toMatchObject({ agent: 'alpha', model: 'small' })
})

it('asks for another model when neither the previous one nor the declared one is offered', async () => {
  const user = userEvent.setup()
  agents([withModels('alpha', 'large')])
  const submit = openDeclared({ agent: 'alpha', model: 'gone' })
  expect(await screen.findByTestId('flow-prefill-model-build')).toHaveTextContent('and neither is the one named in the flow (small). Pick another.')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'small')
  expect(await sentBuild(user, submit)).toMatchObject({ model: 'small' })
})

it('offers no “Agent default” while the declared agent is selected, and returns to the declared model with it', async () => {
  const user = userEvent.setup()
  agents([withModels('alpha', 'small', 'large'), withModels('beta', 'big')])
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun(), todo: todoItem({ id: 't1' }) })
  openDeclared()
  await screen.findByRole('combobox', { name: 'Build model' })
  const offered = async (role: string) => (await optionsOf(user, modelBox(role))).map((o) => o.label)
  expect(await offered('Build')).toEqual(['SMALL', 'LARGE'])
  expect(await offered('Review')).toEqual(['Agent default', 'SMALL', 'LARGE'])
  await chooseOption(user, agentBox('Build'), 'beta')
  expect(await offered('Build')).toEqual(['Agent default', 'BIG'])
  expect(modelBox('Build')).toHaveAttribute('data-value', '')
  await chooseOption(user, agentBox('Build'), 'alpha')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'small')
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_START))
  expect(rpc.calls.find((c) => c.method === METHODS.FLOW_START)?.params).toMatchObject({ roles: { build: { agent: 'alpha', model: 'small' } } })
})

it('uses the declared model as the placeholder of a free-text model', async () => {
  agents([{ ...withModels('alpha', 'small'), allow_custom_model: true }])
  openDeclared()
  expect(await screen.findByRole('combobox', { name: 'Build model' })).toHaveAttribute('placeholder', 'small')
})

it('keeps the note and stops claiming everything when the previous agent returns after the push box was ticked', async () => {
  const user = userEvent.setup()
  const plain = (id: string, ...models: string[]) => ({ ...withModels(id, ...models), options: [] })
  agents([plain('alpha', 'small')])
  const submit = openDeclared({ agent: 'beta', model: 'big' })
  await user.click(await screen.findByRole('checkbox', { name: /Build/ }))
  // 两个角色上一次都有记录：beta 回来之后按预填算是「全部」，可 Build 仍停在换上的 agent 上
  act(() => agents([plain('alpha', 'small'), plain('beta', 'big')]))
  expect(agentBox('Build')).toHaveAttribute('data-value', 'alpha')
  expect(screen.getByTestId('flow-prefill-agent-build')).toHaveTextContent('beta from the previous run was not available')
  expect(screen.getByTestId('flow-prefill')).toHaveTextContent('Some of the choices below')
  await user.click(screen.getByRole('checkbox', { name: /Review/ }))
  expect(await sentBuild(user, submit)).toMatchObject({ agent: 'alpha', model: 'small' })
})

it('selects the previous model again when it returns after the push box was ticked', async () => {
  const user = userEvent.setup()
  const plain = (...models: string[]) => ({ ...withModels('alpha', ...models), options: [] })
  agents([plain('small')])
  openDeclared({ agent: 'alpha', model: 'large' })
  await screen.findByTestId('flow-prefill-model-build')
  await user.click(screen.getByRole('checkbox', { name: /Build/ }))
  act(() => agents([plain('small', 'large')]))
  expect(modelBox('Build')).toHaveAttribute('data-value', 'large')
  expect(screen.queryByTestId('flow-prefill-model-build')).toBeNull()
  expect(screen.getByRole('checkbox', { name: /Build/ })).toBeChecked()
})

it('falls back to the declared agent and model when the prefilled agent drops after the push box was ticked', async () => {
  const user = userEvent.setup()
  const plain = (id: string, ...models: string[]) => ({ ...withModels(id, ...models), options: [] })
  agents([plain('alpha', 'small'), plain('beta', 'big')])
  const submit = openDeclared({ agent: 'beta', model: 'big' })
  await user.click(await screen.findByRole('checkbox', { name: /Build/ }))
  act(() => agents([plain('alpha', 'small'), plain('aaa', 'other')]))
  expect(agentBox('Build')).toHaveAttribute('data-value', 'alpha')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'small')
  expect(screen.getByTestId('flow-prefill-agent-build')).toHaveTextContent('beta from the previous run was not available, so alpha is selected instead.')
  expect(screen.getByRole('checkbox', { name: /Build/ })).not.toBeChecked()
  await confirmAll(user)
  expect(await sentBuild(user, submit)).toMatchObject({ agent: 'alpha', model: 'small' })
})

it('returns to the prefilled agent when the picked one drops', async () => {
  const user = userEvent.setup()
  agents([withModels('alpha', 'small'), withModels('beta', 'big'), withModels('gamma', 'g')])
  openDeclared({ agent: 'beta', model: 'big' })
  await screen.findByTestId('flow-prefill')
  await chooseOption(user, agentBox('Build'), 'gamma')
  act(() => agents([withModels('alpha', 'small'), withModels('beta', 'big')]))
  expect(agentBox('Build')).toHaveAttribute('data-value', 'beta')
  expect(modelBox('Build')).toHaveAttribute('data-value', 'big')
  // 显示的就是上一次的 agent 和模型：没有提示，上面那一行说全部填好了也属实
  expect(screen.queryByRole('note')).toBeNull()
  expect(screen.getByTestId('flow-prefill')).toHaveTextContent('Agents, models and the dispatch limit are filled in from the previous run.')
})

it('shows the note again when the picked agent drops and the previous one is not available either', async () => {
  const user = userEvent.setup()
  const plain = (id: string) => ({ ...withModels(id, 'm'), options: [] })
  agents([plain('alpha'), plain('gamma')])
  openDeclared({ agent: 'beta', model: 'big' })
  await screen.findByTestId('flow-prefill-agent-build')
  await chooseOption(user, agentBox('Build'), 'gamma')
  expect(screen.queryByTestId('flow-prefill-agent-build')).toBeNull()
  act(() => agents([plain('alpha')]))
  expect(screen.getByTestId('flow-prefill-agent-build')).toHaveTextContent('so alpha is selected instead.')
  await user.click(screen.getByRole('checkbox', { name: /Build/ }))
  expect(screen.getByTestId('flow-prefill-agent-build')).toBeVisible()
})

it('keeps a picked model visible after it leaves the list, and sends it', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun(), todo: todoItem({ id: 't1' }) })
  agents([withModels('alpha', 'small', 'large')])
  openDeclared()
  await screen.findByRole('combobox', { name: 'Review model' })
  await chooseOption(user, modelBox('Review'), 'large')
  act(() => agents([withModels('alpha', 'small')]))
  expect(modelBox('Review')).toHaveAttribute('data-value', 'large')
  expect(modelBox('Review')).toHaveTextContent('large')
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_START))
  expect(rpc.calls.find((c) => c.method === METHODS.FLOW_START)?.params).toMatchObject({ roles: { review: { model: 'large' } } })
})

it('says it once when the previous model is also the one named in the flow', async () => {
  agents([withModels('alpha', 'large')])
  openDeclared({ agent: 'alpha', model: 'small' })
  expect(await screen.findByTestId('flow-prefill-model-build')).toHaveTextContent('The model from the previous run (small), which is also the one named in the flow, is no longer offered. Pick another.')
})
