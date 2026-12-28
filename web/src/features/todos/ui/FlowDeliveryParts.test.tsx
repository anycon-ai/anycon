// 检查的覆盖状态什么时候重读 worktree、什么时候不能写「覆盖当前版本」（spec/web.md § 17.3）。
import { act, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { METHODS, type FlowRun, type SessionSummary } from '@/protocol'
import { useGit } from '@/stores/git'
import { useSessions } from '@/stores/sessions'
import { builtinFlow, flowExec, flowRun, gitStatus, summary, worktree } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { ReviewChecks } from './FlowDeliveryParts'

const N = 'n'.repeat(32)
const HEAD = 'b'.repeat(40)
let rpc: FakeRpc

const flow = builtinFlow({ id: 'custom', body: [{ kind: 'check', id: 'unit', name: 'test' }] })
const detail = (run: Partial<FlowRun> = {}) => ({
  run: flowRun({ status: 'done', flow_id: 'custom', ...run }),
  flow,
  has_more: false,
  execs: [
    flowExec({ seq: 1, node: 'work', status: 'ok', session_id: 'other' }),
    flowExec({ seq: 2, node: 'unit', status: 'ok', input_sha: HEAD, outputs: { result: 'pass', output: '' } }),
    flowExec({ seq: 3, node: 'wrap', status: 'ok', session_id: 'delivery' }),
  ],
})

const put = (id: string, over: Partial<SessionSummary> = {}) => act(async () => useSessions.getState().upsertSummaries(N, [summary({ id, status: 'idle', last_seq: 1, worktree: worktree(), ...over })]))

interface Props {
  online?: boolean
  resolving?: boolean
  run?: Partial<FlowRun>
}
function Live({ online = true, resolving = false, run }: Props) {
  const session = useSessions((s) => s.list.delivery)
  return <ReviewChecks nodeId={N} detail={detail(run)} session={session} resolving={resolving} online={online} refreshTick={0} />
}

const row = () => screen.getByTestId('review-check')
const state = () => row().getAttribute('data-state')
const reads = () => rpc.calls.filter((c) => c.method === 'session.git_status').length
const becomes = (value: string) => waitFor(() => expect(state()).toBe(value))

beforeEach(async () => {
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail()
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useGit.setState({ bySession: {} })
  await put('delivery')
})

const dirty = () => {
  rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD, uncommitted: 1 })
}

describe('the worktree status behind the check results', () => {
  it('is read again when a turn finished without the running state being seen', async () => {
    render(<Live />)
    await becomes('covers')
    expect(screen.getByTestId('review-checks-read-at')).toHaveTextContent('Worktree status read at')
    dirty()
    await put('delivery', { last_seq: 5 })
    await becomes('changed')
    expect(reads()).toBe(2)
  })

  it('is not confirmed while the agent works, without a read per event, and read again when it stops', async () => {
    render(<Live />)
    await becomes('covers')
    await put('delivery', { status: 'running', last_seq: 2 })
    expect(state()).toBe('unconfirmed')
    await put('delivery', { status: 'running', last_seq: 3 })
    expect(reads()).toBe(1)
    expect(screen.queryByTestId('review-checks-read-at')).toBeNull()
    dirty()
    await put('delivery', { last_seq: 4 })
    await becomes('changed')
    expect(reads()).toBe(2)
  })

  it('follows the other sessions of the run that share the worktree', async () => {
    await put('other')
    render(<Live />)
    await becomes('covers')
    await put('other', { status: 'running', last_seq: 2 })
    expect(state()).toBe('unconfirmed')
    expect(row()).toHaveTextContent('an agent is still working in this run’s worktree')
    dirty()
    await put('other', { last_seq: 3 })
    await becomes('changed')
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD })
    await put('other', { last_seq: 9 })
    await becomes('covers')
  })

  it('never covers through a session that is in another worktree', async () => {
    render(<Live run={{ worktree: worktree({ id: 'wt_run' }) }} />)
    await act(async () => {})
    expect(state()).toBe('unconfirmed')
    expect(row()).toHaveTextContent('the current worktree status could not be read')
    expect(reads()).toBe(0)
  })

  it('is read again after the node was unreachable', async () => {
    const view = render(<Live />)
    await becomes('covers')
    view.rerender(<Live online={false} />)
    expect(row()).toHaveTextContent('the node is not reachable')
    dirty()
    view.rerender(<Live />)
    expect(state()).not.toBe('covers')
    await becomes('changed')
    expect(reads()).toBe(2)
  })

  it('says it is still looking for the session; an unreachable node is named first', async () => {
    useSessions.setState({ list: {} })
    const view = render(<Live resolving />)
    expect(row()).toHaveTextContent('still looking for the session')
    view.rerender(<Live />)
    expect(row()).toHaveTextContent('no session to read the worktree status through')
    view.rerender(<Live online={false} resolving />)
    expect(row()).toHaveTextContent('the node is not reachable')
  })
})
