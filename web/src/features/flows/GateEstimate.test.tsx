import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowRun } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { FakeRpc } from '@/test/fakeRpc'
import { mirrorLink } from '@/test/fakeMirrorDaemon'
import { builtinFlow, flowExec, flowRun, mockAgent, nodeEntry, nodeInfo } from '@/test/factories'
import { FlowGate } from './FlowGate'
import { TODAY_FOCUS_THROTTLE_MS, TODAY_REREAD_MS } from './GateEstimate'
import { useLibraries } from './library/store'
import { resetFlowRuns } from './service'

const N = 'a'.repeat(32)
const HOST = 'b'.repeat(32)
const gate = { node: 'approve', seq: 2, form: 'review' } as const
const draft = [1, 2].map((n) => ({ title: `T${n}`, what: 'W', done_when: 'D' }))
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true } }) }) }, order: [N], loaded: true })
  config(100, 0)
})

afterEach(() => {
  vi.useRealTimers()
  useLibraries.setState({ nodes: {} })
  setRpc(null)
})

function config(cap: number, used: number): void {
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { paused: false, daily_dispatches: cap, max_sessions: 2 }, today: { dispatches: used }, active_sessions: 0 })
}

function show(run: Partial<FlowRun> = {}, wait: { node: string; seq: number; form: 'review' | 'confirm' } = gate) {
  const value = flowRun({ status: 'waiting', dispatches: 1, gate: wait, ...run })
  const detail = { run: value, flow: builtinFlow(), execs: [flowExec({ seq: 2, node: 'approve', status: 'waiting', draft })], has_more: false }
  return render(<FlowGate nodeId={N} run={value} gate={wait} detail={detail} loading={false} disabled={false} />)
}

const warnings = () => screen.queryAllByTestId('flow-gate-warning').map((el) => `${el.dataset.limit}:${el.dataset.level}`)

it('shows both limits and follows removed items', async () => {
  const user = userEvent.setup()
  config(100, 40)
  show()
  expect(screen.getByTestId('flow-gate-estimate')).toHaveTextContent('these 2 steps will take 5 to 13 more dispatches')
  expect(screen.getByTestId('flow-gate-run-limit')).toHaveTextContent('This run: 1 of 74 used, 73 left.')
  expect(await screen.findByTestId('flow-gate-day-limit')).toHaveTextContent('60 of 100 left.')
  expect(warnings()).toEqual([])
  await user.click(screen.getByRole('button', { name: 'Remove item 2' }))
  expect(screen.getByTestId('flow-gate-estimate')).toHaveTextContent('this step will take 3 to 7 more dispatches')
  await user.click(screen.getByRole('button', { name: 'Remove item 1' }))
  expect(screen.getByTestId('flow-gate-estimate')).toHaveTextContent('approving takes 1 more dispatch')
  expect(rpc.calls.filter((call) => call.method === METHODS.FLOW_CONFIG_GET)).toHaveLength(1)
})

it('warns per limit at both levels without blocking approval', async () => {
  config(10, 6)
  show({ limits: { max_dispatches: 9 } })
  await waitFor(() => expect(warnings()).toEqual(['run:maybe', 'day:short']))
  expect(screen.getByRole('button', { name: 'Approve and continue' })).toBeEnabled()
})

it('keeps what it knows when the config cannot be read', async () => {
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => Promise.reject(new Error('no'))
  show()
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_CONFIG_GET))
  expect(screen.getByTestId('flow-gate-run-limit')).toBeInTheDocument()
  expect(screen.queryByTestId('flow-gate-day-limit')).toBeNull()
  expect(screen.getByRole('button', { name: 'Approve and continue' })).toBeEnabled()
})

it.each([
  ['another flow', { flow_id: 'mine' }, gate],
  ['another gate', {}, { node: 'later', seq: 2, form: 'confirm' }],
] as const)('shows nothing for %s', (_, run, wait) => {
  show(run, wait)
  expect(screen.queryByTestId('flow-gate-estimate')).toBeNull()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_CONFIG_GET)
})

const OTHER = 'c'.repeat(32)
const remote = (kind: string, node: string) => `${kind}@${node.slice(0, 8)}`
const studio = mockAgent({ id: remote('mock', HOST), host: { node_id: HOST, name: 'studio' } })
const laptop = mockAgent({ id: remote('mock', OTHER), host: { node_id: OTHER, name: 'laptop' } })

/** 三个角色的 agent；没写的是本机 agent。 */
function roles(remoteRoles: Partial<Record<'planner' | 'coder' | 'reviewer', string>>): FlowRun['roles'] {
  return Object.fromEntries((['planner', 'coder', 'reviewer'] as const).map((name) => [name, { agent: remoteRoles[name] ?? 'mock', mode: 'auto', no_push: false }]))
}

function links(turns: Record<string, number>): void {
  useNodes.getState().patch(N, { agents: [studio, laptop] })
  rpc.handlers['mirror.links'] = () => ({ links: Object.entries(turns).map(([node_id, remaining_turns]) =>
    mirrorLink({ node_id, name: node_id === HOST ? 'studio' : 'laptop', status: { ...mirrorLink().status!, remaining_turns } })) })
}

const nodeWarnings = () => screen.queryAllByTestId('flow-gate-warning').filter((el) => el.dataset.limit === 'node')

it('counts only the overall check for a mirrored planner', async () => {
  links({ [HOST]: 4 })
  show({ roles: roles({ planner: studio.id }) })
  const quota = await screen.findByTestId('flow-quota')
  expect(quota).toHaveTextContent('studio has 4 turns left')
  expect(quota).toHaveAttribute('data-short', 'false')
  await waitFor(() => expect(screen.getByTestId('flow-gate-day-limit')).toBeInTheDocument())
  expect(warnings()).toEqual([])
  expect(screen.queryByText(/which are not included/)).toBeNull()
})

it.each([
  [3, 'short', 'its share of these dispatches is 4 to 12, and it does not have enough turns left even if'],
  [4, 'maybe', 'its share of these dispatches is 4 to 12; the run may pause'],
] as const)('adds up coder and reviewer on one node with %i turns left', async (turns, level, text) => {
  links({ [HOST]: turns })
  show({ roles: roles({ coder: studio.id, reviewer: studio.id }) })
  await waitFor(() => expect(warnings()).toEqual([`node:${level}`]))
  expect(nodeWarnings()[0]).toHaveTextContent(`studio: ${text}`)
})

it('compares each node with its own share', async () => {
  links({ [HOST]: 1, [OTHER]: 6 })
  show({ roles: roles({ coder: studio.id, reviewer: laptop.id }) })
  await waitFor(() => expect(warnings()).toEqual(['node:short']))
  expect(nodeWarnings()[0]).toHaveTextContent('studio: its share of these dispatches is 2 to 6')
  expect(screen.getAllByTestId('flow-quota').map((el) => el.dataset.short)).toEqual(['true', 'false'])
})

it.each([
  ['has no link status', {}],
  ['is not in the agent list', { [HOST]: 4 }],
])('says the other node’s limits are not included when the node %s', (_, turns) => {
  if (Object.keys(turns).length) rpc.handlers['mirror.links'] = () => ({ links: [mirrorLink({ node_id: HOST })] })
  show({ roles: roles({ coder: studio.id }) })
  expect(screen.getByText(/which are not included/)).toBeInTheDocument()
  expect(screen.queryByTestId('flow-quota')).toBeNull()
})

it('words the warnings for the overall check alone when nothing is left', async () => {
  const user = userEvent.setup()
  links({ [HOST]: 0 })
  config(100, 100)
  show({ limits: { max_dispatches: 1 }, roles: roles({ planner: studio.id }) })
  await user.click(screen.getByRole('button', { name: 'Remove item 2' }))
  await user.click(screen.getByRole('button', { name: 'Remove item 1' }))
  await waitFor(() => expect(warnings()).toEqual(['run:short', 'day:short', 'node:short']))
  const [runLimit, day, node] = screen.getAllByTestId('flow-gate-warning')
  expect(runLimit).toHaveTextContent('not enough left for the overall check')
  expect(day).toHaveTextContent('not enough left for the overall check')
  expect(node).toHaveTextContent('its share of these dispatches is 1, and it does not have enough turns left.')
  expect(screen.getByTestId('flow-gate-estimate')).not.toHaveTextContent('every step passes')
})

it('adds warnings to a status region that is already there', async () => {
  show({ limits: { max_dispatches: 1 } })
  const region = screen.getByTestId('flow-gate-estimate').querySelector('[role="status"]')!
  expect(region).toBeEmptyDOMElement()
  await waitFor(() => expect(region).toContainElement(screen.getByTestId('flow-gate-warning')))
})

it('shows nothing before the snapshot is loaded', () => {
  const run = flowRun({ status: 'waiting', gate })
  render(<FlowGate nodeId={N} run={run} gate={gate} loading disabled={false} />)
  expect(screen.queryByTestId('flow-gate-estimate')).toBeNull()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_CONFIG_GET)
})

const reads = () => rpc.calls.filter((call) => call.method === METHODS.FLOW_CONFIG_GET).length
const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const day = () => screen.getByTestId('flow-gate-day-limit')

it('re-reads today’s count on an interval and when the page comes back', async () => {
  vi.useFakeTimers()
  config(100, 10)
  show()
  await tick(0)
  expect(day()).toHaveTextContent('90 of 100 left.')

  let answer: (value: unknown) => void = () => {}
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => new Promise((resolve) => { answer = resolve })
  await tick(TODAY_REREAD_MS)
  expect(reads()).toBe(2)
  // 新的值到之前照旧显示上一次的
  expect(day()).toHaveTextContent('90 of 100 left.')
  await act(async () => answer({ config: { paused: false, daily_dispatches: 100, max_sessions: 2 }, today: { dispatches: 100 }, active_sessions: 0 }))
  expect(day()).toHaveTextContent('0 of 100 left.')

  config(100, 0)
  await act(async () => { window.dispatchEvent(new Event('focus')) })
  expect(reads()).toBe(2)
  await tick(TODAY_FOCUS_THROTTLE_MS)
  await act(async () => {
    window.dispatchEvent(new Event('focus'))
    document.dispatchEvent(new Event('visibilitychange'))
  })
  expect(reads()).toBe(3)
  expect(day()).toHaveTextContent('100 of 100 left.')

  const hidden = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
  await tick(TODAY_REREAD_MS)
  expect(reads()).toBe(3)
  hidden.mockReturnValue('visible')
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')) })
  expect(reads()).toBe(4)
  hidden.mockRestore()
})

it('re-reads on reconnect and when the cap changes', async () => {
  show()
  await waitFor(() => expect(day()).toHaveTextContent('100 of 100 left.'))
  act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
  expect(screen.queryByTestId('flow-gate-day-limit')).toBeNull()
  config(100, 30)
  act(() => useNodes.getState().patch(N, { conn: 'ready' }))
  await waitFor(() => expect(day()).toHaveTextContent('70 of 100 left.'))
  expect(reads()).toBe(2)
  config(50, 30)
  act(() => useLibraries.setState({ nodes: { [N]: { config: { paused: false, daily_dispatches: 50, max_sessions: 2 } } } }))
  await waitFor(() => expect(day()).toHaveTextContent('20 of 50 left.'))
  expect(reads()).toBe(3)
})
