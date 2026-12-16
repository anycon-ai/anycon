import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it } from 'vitest'
import i18n from '@/i18n'
import { METHODS, type FlowPauseReason } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { builtinFlow, flowExec, flowRun, nodeEntry, nodeInfo } from '@/test/factories'
import { FlowResume } from './FlowResume'
import { resetFlowRuns } from './service'
import { chooseOption } from '@/test/select'

const N = 'n'.repeat(32)
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true } }) }) }, order: [N] })
  rpc.handlers[METHODS.FLOW_RUN_RESUME] = () => flowRun()
})

afterEach(() => setRpc(null))

async function openResume(reason: FlowPauseReason) {
  const user = userEvent.setup()
  render(<FlowResume nodeId={N} run={flowRun({ status: 'paused', pause: { reason } })} disabled={false} />)
  await user.click(screen.getByRole('button', { name: 'Resume run' }))
  const dialog = within(screen.getByRole('dialog'))
  return { user, dialog, submit: dialog.getByRole('button', { name: 'Resume run' }) }
}

const sent = () => rpc.calls.find((call) => call.method === METHODS.FLOW_RUN_RESUME)?.params

it('requires a whole number above the existing limit, up to 10,000', async () => {
  const { user, dialog, submit } = await openResume('limit')
  const input = dialog.getByRole('spinbutton', { name: 'Dispatch limit' })
  for (const value of ['74', '74.5', '10001']) {
    fireEvent.change(input, { target: { value } })
    expect(submit).toBeDisabled()
  }
  expect(sent()).toBeUndefined()
  fireEvent.change(input, { target: { value: '75' } })
  await user.click(submit)
  await waitFor(() => expect(sent()).toEqual({ id: 'r1', limits: { max_dispatches: 75 } }))
})

it('requires a future date for a deadline pause', async () => {
  const { user, dialog, submit } = await openResume('deadline')
  expect(submit).toBeDisabled()
  const input = dialog.getByLabelText('Deadline')
  fireEvent.change(input, { target: { value: '2000-02-03T12:00' } })
  expect(submit).toBeDisabled()
  fireEvent.change(input, { target: { value: '2099-02-03T12:00' } })
  await user.click(submit)
  expect(sent()).toEqual({ id: 'r1', limits: { deadline_ms: new Date('2099-02-03T12:00').getTime() } })
})

it('can explicitly clear the deadline', async () => {
  const { user, dialog, submit } = await openResume('deadline')
  await user.click(dialog.getByRole('checkbox', { name: 'Remove the deadline' }))
  expect(dialog.getByLabelText('Deadline')).toBeDisabled()
  await user.click(submit)
  expect(sent()).toEqual({ id: 'r1', clear: ['deadline_ms'] })
})

it.each([['loop_max', 'again'], ['no_progress', 'proceed']] as const)('requires a loop decision for %s', async (reason, decision) => {
  const { user, dialog, submit } = await openResume(reason)
  expect(submit).toBeDisabled()
  await chooseOption(user, dialog.getByRole('combobox', { name: 'How to continue the loop' }), decision)
  await user.click(submit)
  expect(sent()).toEqual({ id: 'r1', loop: decision })
})

it('resumes an ordinary pause with only the run id', async () => {
  const user = userEvent.setup()
  render(<FlowResume nodeId={N} run={flowRun({ status: 'paused', pause: { reason: 'user' } })} disabled={false} />)
  await user.click(screen.getByRole('button', { name: 'Resume run' }))
  expect(sent()).toEqual({ id: 'r1' })
})

it('resumes an unavailable-agent pause with only the run id, without asking for anything', async () => {
  const user = userEvent.setup()
  render(<FlowResume nodeId={N} run={flowRun({ status: 'paused', pause: { reason: 'agent_unavailable', detail: 'refused' } })} disabled={false} />)
  await user.click(screen.getByRole('button', { name: 'Resume run' }))
  expect(screen.queryByRole('dialog')).toBeNull()
  await waitFor(() => expect(sent()).toEqual({ id: 'r1' }))
})

function conflict() {
  return {
    run: flowRun({ status: 'paused', pause: { reason: 'merge_conflict', node: 'p', seq: 5 }, roles: {
      writer: { agent: 'mock', mode: 'default', no_push: true }, reviewer: { agent: 'mock', mode: 'default', no_push: true },
    } }),
    detail: {
      flow: builtinFlow({ roles: { writer: {}, reviewer: {} }, body: [{ kind: 'parallel', id: 'p', branches: [{ body: [] }, { body: [] }], resolve: { role: 'reviewer' } }] }),
      execs: [flowExec({ node: 'p', seq: 5, status: 'failed', merge: { index: 1, lane: 1, conflicts: ['file.ts'] } })],
    },
  }
}

it('preselects the resolver role and sends the agent merge request with the selected role', async () => {
  const user = userEvent.setup()
  render(<FlowResume nodeId={N} {...conflict()} disabled={false} />)
  expect(screen.getByLabelText('Role')).toHaveAttribute('data-value', 'reviewer')
  await chooseOption(user, screen.getByLabelText('Role'), 'writer')
  await user.click(screen.getByRole('button', { name: 'Let an agent resolve them' }))
  expect(sent()).toEqual({ id: 'r1', merge: { action: 'agent', role: 'writer' } })
})

it('defaults to the first role when no resolve is declared', () => {
  const props = conflict()
  props.detail.flow.body = [{ kind: 'parallel', id: 'p', branches: [{ body: [] }, { body: [] }] }]
  render(<FlowResume nodeId={N} {...props} disabled={false} />)
  expect(screen.getByLabelText('Role')).toHaveAttribute('data-value', 'writer')
})

it('sends resolved and explains an unresolved rejection beneath that action', async () => {
  rpc.handlers[METHODS.FLOW_RUN_RESUME] = () => { throw rpcError('invalid', undefined, 'unresolved') }
  render(<FlowResume nodeId={N} {...conflict()} disabled={false} />)
  const button = screen.getByRole('button', { name: 'I resolved them on the machine' })
  fireEvent.click(button)
  expect(sent()).toEqual({ id: 'r1', merge: { action: 'resolved' } })
  expect(await screen.findByRole('alert')).toHaveTextContent('There are still unresolved conflicts.')
  expect(button.nextElementSibling).toHaveAttribute('role', 'alert')
  expect(screen.getByText(/run git add/)).toBeVisible()
})

it('requires confirmation before dropping changes and sends only the drop action', async () => {
  const user = userEvent.setup()
  render(<FlowResume nodeId={N} {...conflict()} disabled={false} />)
  await user.click(screen.getByRole('button', { name: 'Drop changes from this part' }))
  const dialog = within(screen.getByRole('dialog'))
  expect(dialog.getByText(/stay in a git reference/)).toHaveTextContent('Its step outputs are still available to later steps.')
  expect(sent()).toBeUndefined()
  await user.click(dialog.getByRole('button', { name: 'Cancel' }))
  expect(sent()).toBeUndefined()
  await user.click(screen.getByRole('button', { name: 'Drop changes from this part' }))
  await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Drop changes from this part' }))
  expect(sent()).toEqual({ id: 'r1', merge: { action: 'drop' } })
})

it('waits for the exact conflicting execution before enabling merge actions', () => {
  const props = conflict()
  props.detail.execs = []
  render(<FlowResume nodeId={N} {...props} disabled={false} />)
  for (const name of ['Let an agent resolve them', 'I resolved them on the machine', 'Drop changes from this part']) {
    expect(screen.getByRole('button', { name })).toBeDisabled()
  }
  expect(sent()).toBeUndefined()
})

it.each([['en', 'map'], ['zh', 'map'], ['en', 'parallel'], ['zh', 'parallel']] as const)('uses %s wording for %s recovery and confirmation', async (lang, kind) => {
  await act(async () => { await i18n.changeLanguage(lang) })
  try {
    const props = conflict()
    if (kind === 'map') props.detail.flow.body = [{ kind: 'map', id: 'p', parallel: 2, max: 3, over: { step: 'list', field: 'items' }, body: [] }]
    render(<FlowResume nodeId={N} {...props} disabled={false} />)
    const label = lang === 'en' ? kind === 'map' ? 'Drop changes from this item' : 'Drop changes from this part' : kind === 'map' ? '放弃这一条的改动' : '放弃这一支的改动'
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: label }))
    const dialog = within(screen.getByRole('dialog', { name: label }))
    const note = lang === 'en' ? kind === 'map' ? /Changes from this item will not be merged/ : /Changes from this part will not be merged/ : kind === 'map' ? /这一条的改动不合并/ : /这一支的改动不合并/
    expect(dialog.getByText(note)).toBeVisible()
    await user.click(dialog.getByRole('button', { name: label }))
    expect(sent()).toEqual({ id: 'r1', merge: { action: 'drop' } })
  } finally { await act(async () => { await i18n.changeLanguage('en') }) }
})
