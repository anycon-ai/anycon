// 「让 agent 处理」的对话框（spec/web.md § 4.12，docs/spec/daemon.md § 22.6）：缺的条件说清楚、「不 push」的规则、预览、幂等重试、错误映射。
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, project, summary, todoItem, workspaceBranches } from '@/test/factories'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { linkError } from '@/test/fakeTodoDaemon'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { resetTodosMemory } from '../service'
import { useTodos } from '../store'
import { useTodoHistory } from '../history'
import type { ViewTodo } from '../types'
import { DispatchDialog, type DispatchRework } from './DispatchDialog'
import { chooseOption, optionsOf } from '@/test/select'

const N = 'n'.repeat(32)
let rpc: FakeRpc

const claude = () => mockAgent({ id: 'claude', label: 'Claude Code', options: [{ id: 'no_push', kind: 'bool', label: 'No push', default: false }] })
const item = (over: Partial<ViewTodo> = {}): ViewTodo => ({ ...todoItem({ id: 't1', title: 'Fix the redirect', body: 'details' }), node_id: N, unsynced: false, ...over }) as ViewTodo

function setup(agents = [mockAgent()], projects = [gitProject('proj'), project({ name: 'plain' })]): void {
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', agents, projects, info: nodeInfo({ capabilities: { todo: true, worktree: true } as never }) }) }, order: [N], loaded: true })
}

const preview = (noPush: boolean): string => `Fix the redirect\n\ndetails${noPush ? '\n\nLeave your changes on the branch.' : ''}`
const dispatchCalls = (): Array<Record<string, unknown>> => rpc.calls.filter((c) => c.method === 'todo.dispatch').map((c) => c.params as Record<string, unknown>)
const lastPreviewCall = (): Record<string, unknown> | undefined => rpc.calls.filter((c) => c.method === 'todo.dispatch_preview').at(-1)?.params as Record<string, unknown> | undefined

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers['todo.dispatch_preview'] = (p) => ({ first_message: preview((p as { no_push?: boolean }).no_push !== false) })
  rpc.handlers['todo.dispatch'] = (p) => {
    const q = p as { id: string; project: string }
    return { todo: todoItem({ id: q.id, project: q.project, sessions: ['s-new'] as never, activity: 'working' as never }), session: summary({ id: 's-new', agent: 'claude', status: 'running', todo_id: q.id }) }
  }
  resetTodosMemory()
  useTodos.setState({ nodes: { [N]: { items: { t1: todoItem({ id: 't1' }) }, hydrated: true, synced: true, syncing: false, closed: { expanded: false, loading: false, complete: false, hasMore: false, failed: false } } } })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useTodoHistory.getState().reset()
  useUi.setState({ toasts: [] })
  setup()
})
afterEach(() => {
  setRpc(null)
  vi.restoreAllMocks()
})

describe('changes the node has not saved', () => {
  it.each([
    ['pending', { unsynced: true }],
    ['rejected', { unsynced: true, failed: { code: 'invalid', message: 'no' } }],
  ] as const)('warns that the agent gets the saved text while an edit is %s, without blocking', (_, over) => {
    setup([claude()])
    render(<DispatchDialog item={item({ project: 'proj', ...over } as Partial<ViewTodo>)} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-unsaved')).toHaveTextContent('The agent will get the text the node has saved.')
    expect(screen.getByTestId('dispatch-send')).toBeEnabled()
  })

  it.each([
    { kind: 'editing' },
    { kind: 'moved', reviewed: 'c'.repeat(40), head: 'e'.repeat(40) },
  ] as const)('hides dispatch notices above the changed warning (%s)', (phase) => {
    const rework: DispatchRework = {
      detail: { run: flowRun({ status: 'done' }), flow: builtinFlow(), execs: [], has_more: false },
      phase,
      changed: phase.kind === 'editing',
      refreshDetail: vi.fn(),
      submit: vi.fn(),
      resend: vi.fn(),
    }
    render(<DispatchDialog item={item({ unsynced: true, unreviewed: true, source: { kind: 'agent' } })} rework={rework} open onOpenChange={vi.fn()} />)
    const warning = screen.getByTestId('rework-changed')
    expect(warning.parentElement?.firstElementChild).toBe(warning)
    expect(screen.queryByTestId('dispatch-unsaved')).toBeNull()
    expect(screen.queryByTestId('dispatch-accepts-note')).toBeNull()
  })

  it('says nothing for a saved item', () => {
    setup([claude()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.queryByTestId('dispatch-unsaved')).toBeNull()
  })
})

describe('what is needed before it can be sent', () => {
  it('shows a warning and sends the saved dangerous mode without another confirmation', async () => {
    const user = userEvent.setup()
    const agent = { ...claude(), id: 'custom' }
    setup([agent])
    useNodes.getState().patch(N, { agentDefaults: { custom: { mode: 'yolo' } } })
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-mode')).toHaveAttribute('data-value', 'yolo')
    expect(screen.getByTestId('dangerous-default-hint')).toHaveTextContent('YOLO')
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()[0]).toMatchObject({ settings: { mode: 'yolo' } }))
  })

  it('an item without a project asks for one; picking it enables sending and is sent along (the daemon writes it back)', async () => {
    const user = userEvent.setup()
    setup([claude()])
    render(<DispatchDialog item={item()} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-blocked')).toHaveAttribute('data-reason', 'noProject')
    expect(screen.getByTestId('dispatch-send')).toBeDisabled()
    await chooseOption(user, screen.getByTestId('dispatch-project'), 'proj')
    expect(screen.getByTestId('dispatch-send')).toBeEnabled()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]).toMatchObject({ id: 't1', agent: 'claude', project: 'proj', no_push: true, workspace: { mode: 'worktree' } })
  })

  it('a project that can have a worktree defaults to one; a plain folder says there is no isolation before sending', async () => {
    const user = userEvent.setup()
    setup([claude()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-workspace-worktree')).toBeChecked()
    expect(screen.queryByTestId('dispatch-no-isolation')).toBeNull()
    await user.click(screen.getByTestId('dispatch-workspace-local'))
    expect(screen.getByTestId('dispatch-no-isolation')).toHaveTextContent(/no isolation/i)
    await chooseOption(user, screen.getByTestId('dispatch-project'), 'plain')
    expect(screen.queryByTestId('dispatch-workspace-worktree')).toBeNull()
    expect(screen.getByTestId('dispatch-no-isolation')).toHaveTextContent(/directly in the project directory/i)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.workspace).toBeUndefined() // 不能开 worktree：不带，由 daemon 定（项目目录里）
  })

  it('the node being offline disables sending and says why; an unreviewed agent item says that dispatching accepts it', () => {
    useNodes.getState().patch(N, { conn: 'peer_offline' })
    render(<DispatchDialog item={item({ project: 'proj', unreviewed: true, source: { kind: 'agent' } as never })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-blocked')).toHaveAttribute('data-reason', 'offline')
    expect(screen.getByTestId('dispatch-send')).toBeDisabled()
    expect(screen.getByTestId('dispatch-accepts-note')).toHaveTextContent(/accepts/i)
  })

  it('no ready agent: says so', () => {
    setup([])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-blocked')).toHaveAttribute('data-reason', 'noAgent')
  })

  it('a project whose git state is still being read blocks sending instead of guessing', () => {
    setup([claude()], [project({ name: 'proj', git_pending: true })])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-blocked')).toHaveAttribute('data-reason', 'gitPending')
  })
})

/** 换 agent：和模型在同一个弹层里，点左边那一列；选完收起弹层。 */
async function pickAgent(user: ReturnType<typeof userEvent.setup>, id: string): Promise<void> {
  await user.click(screen.getByTestId('dispatch-model'))
  await user.click(await screen.findByTestId(`dispatch-agent-${id}`))
  expect(screen.getByTestId('dispatch-model')).toHaveAttribute('data-agent', id)
  await user.keyboard('{Escape}')
}

describe('“no push, no pull request”', () => {
  it('is ticked by default and sent as true for an agent that declares the option; the generic options do not show it twice', async () => {
    const user = userEvent.setup()
    setup([claude()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-no-push')).toBeChecked()
    expect(screen.queryByTestId('dispatch-no-push-warning')).toBeNull()
    expect(screen.queryByTestId('info-option-no_push')).toBeNull()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.no_push).toBe(true)
    expect((dispatchCalls()[0]!.settings as { options?: Record<string, unknown> }).options?.no_push).toBeUndefined()
  })

  it('an agent that cannot block it: the box stays ticked, the warning says so, and sending is only possible after unticking (which then states that it may push)', async () => {
    const user = userEvent.setup()
    setup([mockAgent()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-no-push')).toBeChecked()
    expect(screen.getByTestId('dispatch-no-push-warning')).toHaveTextContent(/cannot block/i)
    expect(screen.getByTestId('dispatch-blocked')).toHaveAttribute('data-reason', 'noPushUnsupported')
    expect(screen.getByTestId('dispatch-send')).toBeDisabled()
    await user.click(screen.getByTestId('dispatch-no-push'))
    expect(screen.queryByTestId('dispatch-no-push-warning')).toBeNull()
    expect(screen.getByTestId('dispatch-push-allowed')).toHaveTextContent(/may push/i)
    expect(screen.getByTestId('dispatch-send')).toBeEnabled()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.no_push).toBe(false)
  })

  it('switching to an agent that declares it makes the warning go away', async () => {
    const user = userEvent.setup()
    setup([mockAgent(), claude()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-no-push-warning')).toBeInTheDocument()
    await pickAgent(user, 'claude')
    expect(screen.queryByTestId('dispatch-no-push-warning')).toBeNull()
    expect(screen.getByTestId('dispatch-send')).toBeEnabled()
  })
})

describe('the preview of the first message', () => {
  it('comes from the daemon, is fetched when expanded, and is fetched again when “no push” changes or a new result is recorded; a stale reply never wins', async () => {
    const user = userEvent.setup()
    setup([claude()])
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    expect(rpc.calls.some((c) => c.method === 'todo.dispatch_preview')).toBe(false)
    await user.click(screen.getByTestId('dispatch-preview-toggle'))
    expect(await screen.findByTestId('dispatch-preview')).toHaveTextContent('Leave your changes on the branch.')
    expect(lastPreviewCall()).toEqual({ id: 't1', no_push: true })
    await user.click(screen.getByTestId('dispatch-no-push'))
    await waitFor(() => expect(screen.getByTestId('dispatch-preview')).not.toHaveTextContent('Leave your changes'))
    expect(lastPreviewCall()).toEqual({ id: 't1', no_push: false })
    // 有新结果记进「经过」：重新取
    const before = rpc.calls.filter((c) => c.method === 'todo.dispatch_preview').length
    useTodoHistory.getState().patch(`${N}:t1`, () => ({ loaded: true, events: [{ seq: 1, ts_ms: 1, kind: 'result', session_id: 's', turn: 1, text: 'x', truncated: false } as never] }))
    await waitFor(() => expect(rpc.calls.filter((c) => c.method === 'todo.dispatch_preview').length).toBe(before + 1))
    expect(screen.getByTestId('dispatch-preview-box')).toHaveTextContent(/may differ|differ/i)
  })

  it('is fetched again when the item’s title or body changes while it is open', async () => {
    const user = userEvent.setup()
    setup([claude()])
    const view = render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-preview-toggle'))
    await screen.findByTestId('dispatch-preview')
    const count = () => rpc.calls.filter((c) => c.method === 'todo.dispatch_preview').length
    const n0 = count()
    view.rerender(<DispatchDialog item={item({ project: 'proj', title: 'A new title' })} open onOpenChange={vi.fn()} />)
    await waitFor(() => expect(count()).toBe(n0 + 1))
    view.rerender(<DispatchDialog item={item({ project: 'proj', title: 'A new title', body: 'a new body' })} open onOpenChange={vi.fn()} />)
    await waitFor(() => expect(count()).toBe(n0 + 2))
  })

  it('a node that splits the message into parts: what you wrote and what anycon adds are shown apart, each part labelled', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch_preview'] = () => ({
      first_message: 'x',
      segments: [
        { kind: 'title', text: 'Fix the redirect' },
        { kind: 'earlier_reports', text: '> did half' },
        { kind: 'closing_report', text: 'When you are done…' },
      ],
    })
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-preview-toggle'))
    const box = await screen.findByTestId('dispatch-preview-segments')
    expect(screen.queryByTestId('dispatch-preview')).toBeNull()
    const segs = box.querySelectorAll('[data-testid="prompt-segment"]')
    expect([...segs].map((s) => (s as HTMLElement).dataset.authored)).toEqual(['true', 'false', 'false'])
    expect(segs[1]).toHaveTextContent('Earlier reports')
    expect(segs[2]).toHaveTextContent('Closing report request')
  })

  it('a refusal (the item is closed) is shown in words', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch_preview'] = () => {
      throw rpcError('invalid', 'id', 'closed')
    }
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-preview-toggle'))
    expect(await screen.findByTestId('dispatch-preview-error')).toHaveTextContent(/closed/i)
  })
})

describe('sending', () => {
  it('a retry after a lost reply uses the same message id; changing a parameter takes a new one; success stops reusing it', async () => {
    const user = userEvent.setup()
    setup([claude(), mockAgent()])
    let first = true
    rpc.handlers['todo.dispatch'] = (p) => {
      if (first) {
        first = false
        throw linkError('timeout')
      }
      const q = p as { id: string; project: string }
      return { todo: todoItem({ id: q.id, project: q.project, sessions: ['s-new'] as never }), session: summary({ id: 's-new', todo_id: q.id }) }
    }
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    expect(await screen.findByTestId('dispatch-error')).toHaveTextContent(/safe to try again|will not start a second/i)
    // 换了 agent：参数变了，新的 message_id
    await pickAgent(user, 'mock')
    await user.click(screen.getByTestId('dispatch-no-push'))
    await pickAgent(user, 'claude')
    await user.click(screen.getByTestId('dispatch-no-push')) // 回到第一次的参数
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    const [a, b] = dispatchCalls()
    expect(typeof a!.message_id).toBe('string')
    expect(b!.message_id).toBe(a!.message_id)
  })

  it('works on a plain-http origin where crypto.randomUUID does not exist', async () => {
    const user = userEvent.setup()
    setup([claude()])
    // 非安全上下文里没有这个方法：在实例上遮住原型上的那个，测完删掉
    const own = Object.getOwnPropertyDescriptor(crypto, 'randomUUID')
    Object.defineProperty(crypto, 'randomUUID', { value: undefined, configurable: true })
    try {
      render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
      await user.click(screen.getByTestId('dispatch-send'))
      await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
      expect(dispatchCalls()[0]!.message_id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)
    } finally {
      if (own) Object.defineProperty(crypto, 'randomUUID', own)
      else delete (crypto as { randomUUID?: unknown }).randomUUID
    }
  })

  it('different parameters get a different message id', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw linkError('timeout')
    }
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    await user.click(screen.getByTestId('dispatch-no-push'))
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(dispatchCalls()[1]!.message_id).not.toBe(dispatchCalls()[0]!.message_id)
  })

  it('success: the dialog closes, the item and the new session are in the stores (the status dot works at once), and a toast offers the session', async () => {
    const user = userEvent.setup()
    setup([claude()])
    const onOpenChange = vi.fn()
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false))
    expect(useTodos.getState().nodes[N]!.items.t1!.sessions).toEqual(['s-new'])
    expect(useSessions.getState().list['s-new']!.status).toBe('running')
    const toast = useUi.getState().toasts.find((x) => x.kind === 'info')!
    expect(toast.action?.label).toMatch(/open/i)
  })

  it.each([
    ['closed', () => rpcError('invalid', 'id', 'closed'), /closed/i],
    ['too many', () => rpcError('invalid', 'id', 'too_many_sessions'), /20 times/i],
    ['no project', () => rpcError('invalid', 'project'), /project/i],
    ['no_push unsupported', () => rpcError('unsupported', 'no_push', 'no_push'), /cannot block|untick/i],
    ['old daemon', () => rpcError('unsupported'), /does not support|update/i],
    ['agent unavailable', () => rpcError('agent_unavailable'), /not available/i],
    ['invalid settings', () => rpcError('invalid_settings', 'thinking'), /does not accept/i],
    ['forbidden', () => rpcError('forbidden'), /not allowed|cannot/i],
    ['not found', () => rpcError('not_found'), /not found|no longer/i],
  ])('maps the error “%s” to words and keeps the dialog open', async (_name, make, text) => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw make()
    }
    const onOpenChange = vi.fn()
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await user.click(screen.getByTestId('dispatch-send'))
    expect(await screen.findByTestId('dispatch-error')).toHaveTextContent(text)
    expect(onOpenChange).not.toHaveBeenCalledWith(false)
    expect(screen.getByTestId('dispatch-send')).toBeEnabled()
  })
})

describe('closing and reopening, and the message id', () => {
  const ids = (): string[] => dispatchCalls().map((c) => c.message_id as string)

  it('reopening starts over: “no push” is ticked again, the old error and the preview are gone', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw rpcError('agent_unavailable')
    }
    const it1 = item({ project: 'proj' })
    const view = render(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-no-push')) // 取消勾选
    await user.click(screen.getByTestId('dispatch-preview-toggle'))
    await screen.findByTestId('dispatch-preview')
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    view.rerender(<DispatchDialog item={it1} open={false} onOpenChange={vi.fn()} />)
    view.rerender(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-no-push')).toBeChecked()
    expect(screen.queryByTestId('dispatch-error')).toBeNull()
    expect(screen.queryByTestId('dispatch-preview')).toBeNull()
    expect(screen.queryByTestId('dispatch-push-allowed')).toBeNull()
  })

  it('a lost reply keeps the id for the retry, even after closing and reopening the dialog', async () => {
    const user = userEvent.setup()
    setup([claude()])
    let n = 0
    rpc.handlers['todo.dispatch'] = (p) => {
      if (n++ === 0) throw linkError('timeout')
      const q = p as { id: string }
      return { todo: todoItem({ id: q.id, sessions: ['s-new'] as never }), session: summary({ id: 's-new', todo_id: q.id }) }
    }
    const it1 = item({ project: 'proj' })
    const view = render(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    view.rerender(<DispatchDialog item={it1} open={false} onOpenChange={vi.fn()} />)
    view.rerender(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(ids()[1]).toBe(ids()[0])
  })

  it('once the item has gained a session after a lost reply (the first attempt did go through), the next send gets a new id', async () => {
    const user = userEvent.setup()
    setup([claude()])
    let n = 0
    rpc.handlers['todo.dispatch'] = () => {
      if (n++ === 0) throw linkError('timeout')
      return { todo: todoItem({ id: 't1', sessions: ['s1', 's2'] as never }), session: summary({ id: 's2', todo_id: 't1' }) }
    }
    const view = render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    view.rerender(<DispatchDialog item={item({ project: 'proj', sessions: ['s1'] as never })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(ids()[1]).not.toBe(ids()[0])
  })

  it('after an error reply from the node (nothing was started) the next send gets a new id', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw rpcError('agent_unavailable')
    }
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(ids()[1]).not.toBe(ids()[0])
  })

  it('a deliberate re-dispatch with the same parameters after a success is a new request, not the first session again', async () => {
    const user = userEvent.setup()
    setup([claude()])
    const onOpenChange = vi.fn()
    const view = render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false))
    view.rerender(<DispatchDialog item={item({ project: 'proj', sessions: ['s-new'] as never })} open={false} onOpenChange={onOpenChange} />)
    view.rerender(<DispatchDialog item={item({ project: 'proj', sessions: ['s-new'] as never })} open onOpenChange={onOpenChange} />)
    await act(async () => undefined)
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(ids()[1]).not.toBe(ids()[0])
  })

  it('reopening while a lost-reply id is pending restores that attempt’s parameters (no push, workspace) and says it may have gone through', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw linkError('timeout')
    }
    const it1 = item({ project: 'proj' })
    const view = render(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-workspace-local'))
    await user.click(screen.getByTestId('dispatch-no-push')) // 取消勾选
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    view.rerender(<DispatchDialog item={it1} open={false} onOpenChange={vi.fn()} />)
    view.rerender(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    expect(screen.getByTestId('dispatch-pending-note')).toHaveTextContent(/may have gone through/)
    expect(screen.getByTestId('dispatch-no-push')).not.toBeChecked()
    expect(screen.getByTestId('dispatch-workspace-local')).toBeChecked()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(dispatchCalls()[1]).toMatchObject({ no_push: false, workspace: { mode: 'local' } })
    expect(dispatchCalls()[1]!.message_id).toBe(dispatchCalls()[0]!.message_id)
  })

  it('a different workspace is a different attempt: it gets a new message id', async () => {
    const user = userEvent.setup()
    setup([claude()])
    rpc.handlers['todo.dispatch'] = () => {
      throw linkError('timeout')
    }
    render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={vi.fn()} />)
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    await user.click(screen.getByTestId('dispatch-workspace-local'))
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(ids()[1]).not.toBe(ids()[0])
  })

  it('with no pending attempt, reopening shows no such note', async () => {
    setup([claude()])
    const it1 = item({ project: 'proj' })
    const view = render(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    view.rerender(<DispatchDialog item={it1} open={false} onOpenChange={vi.fn()} />)
    view.rerender(<DispatchDialog item={it1} open onOpenChange={vi.fn()} />)
    expect(screen.queryByTestId('dispatch-pending-note')).toBeNull()
  })
})

it('offers mirror choices for dispatch and switches to the mirror modes when selected', async () => {
  const user = userEvent.setup()
  const mirror = mirroredAgent()
  setup([claude(), mirror, mirroredAgent({ id: 'offline', status: 'error', issue: { code: 'host_offline', message: 'offline' } })])
  render(<DispatchDialog item={item({ project: 'plain' })} open onOpenChange={vi.fn()} />)
  await user.click(screen.getByTestId('dispatch-model'))
  expect(screen.getByTestId('dispatch-agent-offline')).toHaveAttribute('aria-disabled', 'true')
  await user.click(screen.getByTestId(`dispatch-agent-${mirror.id}`))
  await user.keyboard('{Escape}')
  expect(screen.getByTestId('mirror-agent-location')).toHaveTextContent('runs on Builder')
  await user.click(screen.getByTestId('dispatch-mode'))
  expect(screen.getByTestId('dispatch-mode-accept_edits')).toHaveTextContent('Accept edits automatically')
  expect(screen.queryByTestId('dispatch-mode-yolo')).toBeNull()
  await user.click(screen.getByTestId('dispatch-mode-accept_edits'))
  await user.click(screen.getByTestId('dispatch-no-push'))
  await user.click(screen.getByTestId('dispatch-send'))
  await waitFor(() => expect(dispatchCalls()[0]).toMatchObject({ agent: mirror.id, no_push: false, settings: { mode: 'accept_edits' } }))
})

it('with nothing usable but listed mirror agents: lists them with the reason instead of a model picker', async () => {
  const user = userEvent.setup()
  setup([mirroredAgent({ id: 'offline', status: 'error', issue: { code: 'host_offline', message: 'offline' } })])
  render(<DispatchDialog item={item({ project: 'plain' })} open onOpenChange={vi.fn()} />)
  expect(screen.queryByTestId('dispatch-model')).toBeNull()
  await user.click(screen.getByTestId('dispatch-agent'))
  expect(screen.getByTestId('dispatch-agent-offline')).toHaveTextContent('The node hosting this agent is offline.')
})

describe('the starting point of a new worktree', () => {
  const noteText = () => screen.getByTestId('dispatch-base-note').textContent
  const open = (over: Partial<ViewTodo> = {}) => render(<DispatchDialog item={item({ project: 'proj', ...over })} open onOpenChange={vi.fn()} />)
  const loaded = () => waitFor(() => expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'origin/main'))

  beforeEach(() => {
    rpc.handlers['workspace.branches'] = () => workspaceBranches()
    setup([claude()])
  })

  it('defaults to the node’s base without sending one, and says local commits that are not pushed are left out', async () => {
    const user = userEvent.setup()
    open()
    await loaded()
    expect(noteText()).toBe('The agent starts from origin/main as the node last fetched it (it does not fetch first). Commits on the local branch main that have not been pushed are not included.')
    expect(screen.queryByTestId('dispatch-base-dirty')).toBeNull()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.workspace).toEqual({ mode: 'worktree' })
  })

  it('sends a picked local branch and says it includes commits not pushed; picking the default again sends none', async () => {
    const user = userEvent.setup()
    open()
    await loaded()
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    expect(noteText()).toBe('The agent starts from the local branch dev as it is now, including commits that have not been pushed.')
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'origin/main')
    expect(screen.getByTestId('dispatch-base-note')).toHaveAttribute('data-kind', 'remote')
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.workspace).toEqual({ mode: 'worktree', base: 'dev' })
  })

  it('a dirty project says uncommitted changes stay behind; working in the project directory shows neither the choice nor the lines', async () => {
    const user = userEvent.setup()
    setup([claude()], [gitProject('proj', { dirty: true })])
    open()
    await loaded()
    expect(screen.getByTestId('dispatch-base-dirty')).toHaveTextContent('Uncommitted changes in the project directory are not carried over.')
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    await user.click(screen.getByTestId('dispatch-workspace-local'))
    expect(screen.queryByTestId('dispatch-base')).toBeNull()
    expect(screen.queryByTestId('dispatch-base-note')).toBeNull()
    expect(screen.queryByTestId('dispatch-base-dirty')).toBeNull()
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.workspace).toEqual({ mode: 'local' })
  })

  it('a detached HEAD names the commit it starts from', async () => {
    rpc.handlers['workspace.branches'] = () => workspaceBranches({ current: undefined, default_base: 'a'.repeat(40) })
    open()
    await waitFor(() => expect(noteText()).toBe('The project directory is not on a branch (detached HEAD). The agent starts from its current commit aaaaaaaaaaaa.'))
  })

  it('a branch list that cannot be read says so and dispatch goes on with the default', async () => {
    const user = userEvent.setup()
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    rpc.handlers['workspace.branches'] = () => { throw rpcError('internal') }
    open()
    await waitFor(() => expect(noteText()).toBe('Could not read the branch list. The node uses its default starting point.'))
    expect(screen.getByTestId('dispatch-base-note')).toHaveAttribute('data-kind', 'failed')
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    expect(dispatchCalls()[0]!.workspace).toEqual({ mode: 'worktree' })
  })

  it('changing the project reads that project’s branches and drops the choice, also after switching back', async () => {
    const user = userEvent.setup()
    setup([claude()], [gitProject('proj'), gitProject('other')])
    open()
    await loaded()
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    await chooseOption(user, screen.getByTestId('dispatch-project'), 'other')
    await loaded()
    expect(rpc.calls.filter((c) => c.method === 'workspace.branches').at(-1)!.params).toEqual({ project: 'other' })
    await chooseOption(user, screen.getByTestId('dispatch-project'), 'proj')
    await loaded()
  })

  it('a retry after a lost reply keeps the base and the message id, also after reopening', async () => {
    const user = userEvent.setup()
    rpc.handlers['todo.dispatch'] = () => { throw linkError('timeout') }
    const onOpenChange = vi.fn()
    const view = render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await loaded()
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    await user.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
    view.rerender(<DispatchDialog item={item({ project: 'proj' })} open={false} onOpenChange={onOpenChange} />)
    view.rerender(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await waitFor(() => expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'dev'))
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(2))
    expect(dispatchCalls()[1]!.workspace).toEqual({ mode: 'worktree', base: 'dev' })
    expect(dispatchCalls()[1]!.message_id).toBe(dispatchCalls()[0]!.message_id)
    // 换了起点就是另一次派发
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'main')
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(3))
    expect(dispatchCalls()[2]!.message_id).not.toBe(dispatchCalls()[0]!.message_id)
  })

  const note = () => screen.getByTestId('dispatch-base-note')
  const branchCalls = () => rpc.calls.filter((c) => c.method === 'workspace.branches')
  const send = async (user: ReturnType<typeof userEvent.setup>) => {
    await user.click(screen.getByTestId('dispatch-send'))
    await waitFor(() => expect(dispatchCalls()).toHaveLength(1))
    return dispatchCalls()[0]!.workspace
  }

  it('a default that is a local branch without an upstream is described as local and no base is sent', async () => {
    const user = userEvent.setup()
    rpc.handlers['workspace.branches'] = () => workspaceBranches({ default_base: 'main', remote: [] })
    open()
    await waitFor(() => expect(note()).toHaveAttribute('data-kind', 'local'))
    expect(noteText()).toBe('The agent starts from the local branch main as it is now, including commits that have not been pushed.')
    expect(await send(user)).toEqual({ mode: 'worktree' })
  })

  it('a remote branch picked on a detached HEAD says nothing about a local branch', async () => {
    const user = userEvent.setup()
    rpc.handlers['workspace.branches'] = () => workspaceBranches({ current: undefined, default_base: 'a'.repeat(40) })
    open()
    await waitFor(() => expect(note()).toHaveAttribute('data-kind', 'detached'))
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'origin/main')
    expect(note()).toHaveAttribute('data-kind', 'remoteOnly')
    expect(noteText()).toBe('The agent starts from origin/main as the node last fetched it (it does not fetch first).')
  })

  it('a default that is neither a local nor a remote branch is only named', async () => {
    const user = userEvent.setup()
    rpc.handlers['workspace.branches'] = () => workspaceBranches({ default_base: 'v1.0' })
    open()
    await waitFor(() => expect(note()).toHaveAttribute('data-kind', 'other'))
    expect(noteText()).toBe('The agent starts from v1.0.')
    expect(await send(user)).toEqual({ mode: 'worktree' })
  })

  it('while the list is being read it says so and dispatch is allowed with the default', async () => {
    const user = userEvent.setup()
    rpc.handlers['workspace.branches'] = () => new Promise(() => {})
    open()
    expect(note()).toHaveAttribute('data-kind', 'loading')
    expect(noteText()).toBe('Reading the branch list. If you send now, the node uses its default starting point.')
    expect(await send(user)).toEqual({ mode: 'worktree' })
  })

  it('reopening does not present the previous list while it is read again', async () => {
    const onOpenChange = vi.fn()
    const view = render(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    await loaded()
    rpc.handlers['workspace.branches'] = () => new Promise(() => {})
    view.rerender(<DispatchDialog item={item({ project: 'proj' })} open={false} onOpenChange={onOpenChange} />)
    view.rerender(<DispatchDialog item={item({ project: 'proj' })} open onOpenChange={onOpenChange} />)
    expect(note()).toHaveAttribute('data-kind', 'loading')
    expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', '')
    expect(branchCalls()).toHaveLength(2)
  })

  it('a refused base reads the list again, keeps the choice, and a deleted branch is no longer listed once another is picked', async () => {
    const user = userEvent.setup()
    rpc.handlers['todo.dispatch'] = () => { throw rpcError('invalid', undefined, 'bad_base') }
    open()
    await loaded()
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'dev')
    rpc.handlers['workspace.branches'] = () => workspaceBranches({ local: ['main'] })
    await user.click(screen.getByTestId('dispatch-send'))
    expect(await screen.findByTestId('dispatch-error')).toHaveTextContent('That base does not exist in the repository.')
    await waitFor(() => expect(branchCalls()).toHaveLength(2))
    expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'dev')
    await chooseOption(user, screen.getByTestId('dispatch-base'), 'origin/main')
    expect((await optionsOf(user, screen.getByTestId('dispatch-base'))).map((o) => o.label)).toEqual(['main', 'origin/main'])
  })

  it('reads the project again on open, so a change made since is shown', async () => {
    rpc.handlers['workspace.list'] = () => ({ root: '/w', projects: [gitProject('proj', { dirty: true })] })
    open()
    expect(await screen.findByTestId('dispatch-base-dirty')).toBeInTheDocument()
    await loaded()
    expect(rpc.calls.filter((c) => c.method === 'workspace.list')).toHaveLength(1)
  })

  it('does not read the project while the node is offline', () => {
    useNodes.getState().patch(N, { conn: 'peer_offline' })
    open()
    expect(rpc.methods()).not.toContain('workspace.list')
  })

  it('ignores a late branch list of the previously chosen project', async () => {
    const user = userEvent.setup()
    setup([claude()], [gitProject('proj'), gitProject('other')])
    let release = (): void => {}
    const late = new Promise<void>((resolve) => { release = resolve })
    rpc.handlers['workspace.branches'] = async (p) => {
      if ((p as { project: string }).project === 'other') return workspaceBranches({ default_base: 'main', remote: [] })
      await late
      return workspaceBranches()
    }
    open()
    await chooseOption(user, screen.getByTestId('dispatch-project'), 'other')
    await waitFor(() => expect(note()).toHaveAttribute('data-kind', 'local'))
    await act(async () => release())
    expect(note()).toHaveAttribute('data-kind', 'local')
    expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'main')
  })
})
