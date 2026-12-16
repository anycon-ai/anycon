import type { ComponentProps } from 'react'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { METHODS, type FlowNode, type FlowPause, type FlowStartParams, type NodeCapabilities } from '@/protocol'
import { bumpMirrorLinks } from '@/features/mirror/links'
import i18n from '@/i18n'
import { builtinFlow, flowExec, flowRun, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { mirrorLink, mirrorStatus } from '@/test/fakeMirrorDaemon'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { FlowStartForm } from './FlowStartForm'
import { pauseText } from './labels'
import { checkPlaces, shellArg } from './remoteChecks'
import { PauseDetail, RunOutline } from './RunOutline'
import { chooseOption, optionsOf } from '@/test/select'

vi.mock('@tanstack/react-router', async orig => {
  const { mockRouter, StubLink } = await import('@/test/routerMock')
  return {
    ...mockRouter(await orig<object>(), vi.fn()),
    Link: ({ hash, ...props }: ComponentProps<typeof StubLink> & { hash?: string }) => <StubLink {...props} to={props.to + (hash ? '#' + hash : '')} />,
  }
})

const N = 'n'.repeat(32)
const C = 'c'.repeat(32)
const builder = (over: Parameters<typeof mirrorLink>[0] = {}) => mirrorLink({
  node_id: C,
  device_id: 'dev1',
  name: 'Linux box',
  status: mirrorStatus({ checks: { projects: [{ project: 'app', names: ['test', 'lint'], defined: ['test'] }], remaining: 3, max: 1 } }),
  ...over,
})
const check: FlowNode = { kind: 'check', id: 'verify', name: 'test' }
const flow = builtinFlow({ id: 'mine', roles: {}, body: [check], bounds: { max_dispatches: 1, max_parallel: 1 } })

let rpc: FakeRpc
let localDefined: boolean
beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  localDefined = true
  rpc.handlers[METHODS.FLOW_GET] = () => flow
  rpc.handlers[METHODS.FLOW_CHECKS] = () => ({ checks: localDefined ? [{ project: 'proj', name: 'test', command: ['cargo', 'test'], timeout_ms: 600_000 }] : [] })
  rpc.handlers['mirror.links'] = () => ({ links: [builder()] })
  rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError('invalid', 'checks.verify', 'out_of_scope') }
})
afterEach(() => setRpc(null))

function open(capabilities: Partial<NodeCapabilities> = { flow_remote_check: true }) {
  useNodes.setState({ order: [N], byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true, ...capabilities } }), agents: [mockAgent({ options: [{ id: 'no_push', label: 'No push', kind: 'bool', default: true }] })] }) } })
  render(<FlowStartForm flowId="mine" item={{ ...todoItem({ id: 't1' }), node_id: N, unsynced: false }} project="proj" worktreeReady busy={false} setBusy={vi.fn()} onClose={vi.fn()} />)
}
const start = () => screen.getByRole('button', { name: 'Start flow' })
const where = () => screen.findByRole('combobox', { name: 'Where to run verify' })
const startParams = () => rpc.calls.find(c => c.method === METHODS.FLOW_START)?.params as FlowStartParams | undefined

describe('choosing where a check runs', () => {
  it('keeps the old form on a node without the capability', async () => {
    open({})
    await waitFor(() => expect(start()).toBeEnabled())
    expect(screen.queryByRole('combobox', { name: /Where to run/ })).toBeNull()
    expect(rpc.methods()).not.toContain('mirror.links')
  })

  it('defaults to this node and sends the chosen node with a note about the code', async () => {
    open()
    const select = await where()
    expect(select).toHaveAttribute('data-value', 'local')
    expect(screen.queryByText(/is sent to/)).toBeNull()
    await chooseOption(userEvent, select, 'Linux box · app')
    expect(screen.getByText('The code as of this step is sent to Linux box, and the check command defined there runs it.')).toBeVisible()
    expect(screen.queryByText('cargo test')).toBeNull()
    await userEvent.click(start())
    expect(startParams()?.checks).toEqual({ verify: { node: C, project: 'app' } })
    expect(await screen.findByRole('alert')).toHaveTextContent('The node chosen for step “verify” no longer allows this check.')
  })

  it('sends no checks when the step stays on this node', async () => {
    open()
    await where()
    await waitFor(() => expect(start()).toBeEnabled())
    await userEvent.click(start())
    expect(startParams()).not.toHaveProperty('checks')
  })

  it('needs an explicit choice when the check is only defined on another node', async () => {
    localDefined = false
    open()
    const select = await where()
    expect(select).toHaveAttribute('data-value', '')
    expect((await optionsOf(userEvent, select)).map((o) => o.label)).not.toContain('This node')
    expect(screen.getByText('Missing checks for this project — test')).toBeVisible()
    expect(start()).toBeDisabled()
    await chooseOption(userEvent, select, 'Linux box · app')
    expect(start()).toBeEnabled()
    expect(screen.queryByText(/Missing checks/)).toBeNull()
  })

  it('does not offer an offline node', async () => {
    rpc.handlers['mirror.links'] = () => ({ links: [builder({ online: false })] })
    open()
    const select = await where()
    expect((await optionsOf(userEvent, select)).find((o) => o.label === 'Linux box · app (offline)')?.disabled).toBe(true)
  })

  it('keeps a node that goes offline selected and blocks the start until it is back', async () => {
    let online = true
    rpc.handlers['mirror.links'] = () => ({ links: [builder({ online })] })
    open()
    const select = await where()
    await chooseOption(userEvent, select, 'Linux box · app')
    expect(start()).toBeEnabled()

    online = false
    act(() => bumpMirrorLinks(N))
    await waitFor(() => expect(select).toHaveTextContent(/^Linux box · app \(offline\)$/))
    expect((await optionsOf(userEvent, select)).find((o) => o.label === 'Linux box · app (offline)')?.disabled).toBe(true)
    expect(screen.getByText("The node chosen for this step can't run it right now. Choose again.")).toBeVisible()
    expect(start()).toBeDisabled()

    online = true
    act(() => bumpMirrorLinks(N))
    await waitFor(() => expect(start()).toBeEnabled())
    expect(select).toHaveTextContent(/^Linux box · app$/)
  })

  it('asks again when the chosen node is no longer linked, without falling back to this node', async () => {
    let links = [builder()]
    rpc.handlers['mirror.links'] = () => ({ links })
    open()
    const select = await where()
    await chooseOption(userEvent, select, 'Linux box · app')

    links = []
    act(() => bumpMirrorLinks(N))
    await waitFor(() => expect(select).toHaveTextContent(/^Choose where to run$/))
    expect((await optionsOf(userEvent, select)).some((o) => /Linux box/.test(o.label))).toBe(false)
    expect(start()).toBeDisabled()

    await chooseOption(userEvent, select, 'This node')
    expect(start()).toBeEnabled()
    await userEvent.click(start())
    expect(startParams()).not.toHaveProperty('checks')
  })

  it.each([
    ['agent_unavailable', undefined, 'The node chosen for step “verify” is offline.'],
    ['invalid', 'not_linked', 'The node chosen for step “verify” is no longer connected to this node.'],
    ['invalid', 'out_of_scope', 'The node chosen for step “verify” no longer allows this check. Choose again, or change what it allows on that machine.'],
  ] as const)('explains a %s %s refusal of the chosen node and reads the links again', async (code, reason, text) => {
    rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError(code, 'checks.verify', reason) }
    open()
    await chooseOption(userEvent, await where(), 'Linux box · app')
    const reads = () => rpc.methods().filter(method => method === 'mirror.links').length
    const before = reads()
    await userEvent.click(start())
    expect(await screen.findByRole('alert')).toHaveTextContent(text)
    await waitFor(() => expect(reads()).toBe(before + 1))
  })

  it('only offers places where the check is listed and defined', () => {
    expect(checkPlaces([builder()], 'test')).toEqual([{ node: C, project: 'app', online: true }])
    expect(checkPlaces([builder()], 'lint')).toEqual([])
    expect(checkPlaces([builder({ status: mirrorStatus() })], 'test')).toEqual([])
  })

  it('quotes arguments from another node before showing them as a command', () => {
    expect(shellArg('app:test')).toBe('app:test')
    expect(shellArg("it's $(x)")).toBe("'it'\\''s $(x)'")
    expect(shellArg('a\u001bb', '<project>')).toBe('<project>')
  })
})

const run = flowRun({ status: 'paused', checks: { verify: { node: C, project: 'my app' } } })

describe('a check that runs on another node', () => {
  it('says which node the step is on', () => {
    render(<RunOutline flow={flow} run={run} links={[builder()]} execs={[flowExec({ node: 'verify', remote_node: C })]} nodeParam="nnnnnnnn" />)
    expect(screen.getByText('On Linux box')).toBeVisible()
  })

  it.each([
    ['checks_off', 'anycon config set mirror.checks true'],
    ['out_of_scope', "anycon mirror set-scope --requester dev1 --check 'my app:test'"],
    ['undefined', "anycon flow check set 'my app' test -- <command>"],
    ['spawn', "anycon flow check ls --project 'my app'"],
  ])('says what to run on that node for %s', (detail, command) => {
    render(<PauseDetail node={N} flow={flow} run={run} links={[builder()]} pause={{ reason: 'check', node: 'verify', detail }} />)
    expect(screen.getByText(command)).toBeVisible()
    expect(screen.getByRole('button', { name: 'Copy' })).toBeVisible()
    expect(screen.getByText(/Linux box/)).toBeVisible()
  })

  it.each([
    ['no_project', /has no git project named my app/],
    ['base_missing', /does not have this run's base commit/],
    ['bad_bundle', /could not import this run's code/],
  ])('explains %s', (detail, text) => {
    render(<PauseDetail node={N} flow={flow} run={run} links={[builder()]} pause={{ reason: 'check', node: 'verify', detail }} />)
    expect(screen.getByText(text)).toBeVisible()
  })

  it('explains why the node is unavailable', () => {
    const text = (pause: Omit<FlowPause, 'reason' | 'node'>) => pauseText(i18n.t, { reason: 'node_unavailable', node: 'verify', ...pause }, () => 'later', { roles: {}, checks: run.checks, links: [builder()] })
    expect(text({ detail: 'offline' }).label).toBe('Linux box, which runs this check, is offline')
    expect(text({ detail: 'refused', resume_at_ms: 1 }).hint).toContain('It will be tried again at later.')
    expect(text({ detail: 'refused' }).hint).toContain('Resume the run when that is sorted out.')
    expect(text({ detail: 'something_new' })).toEqual({ label: 'the node that runs the check is not available' })
    expect(pauseText(i18n.t, { reason: 'node_unavailable', node: 'other', detail: 'offline' }, () => '', { roles: {} }).label).toBe('the node that runs this check is offline')
  })
})
