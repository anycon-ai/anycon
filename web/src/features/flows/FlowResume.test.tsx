import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { METHODS, type FlowPauseReason } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { FakeRpc } from '@/test/fakeRpc'
import { flowRun, nodeEntry, nodeInfo } from '@/test/factories'
import { FlowResume } from './FlowResume'
import { resetFlowRuns } from './service'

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
  await user.selectOptions(dialog.getByRole('combobox', { name: 'How to continue the loop' }), decision)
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
