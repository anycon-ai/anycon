// 单独停一个后台任务、看后台命令的输出（spec/web.md § 4.6 的 `task`）：按钮只在会话页给了 `TaskControlContext` 时出现；
// 输出点开才读，任务在跑时隔几秒再读，结束时补读一次。
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import type { Event, SessionTaskOutputResult } from '@/protocol'
import { useUi } from '@/stores/ui'
import { evs, resetSeq } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { buildView, type TaskSnapshot } from '../reducer'
import { allTasks } from '../tasks'
import { TaskControlContext } from './taskControlContext'
import { TASK_OUTPUT_POLL_MS } from './TaskOutput'
import { BackgroundTasksChip, TaskPanel } from './Tasks'

type TaskEvent = Extract<Event, { type: 'task' }>
const CONTROL = { nodeId: 'n'.repeat(32), sessionId: 'sess_a' }
let rpc: FakeRpc

const task = (over: Partial<TaskEvent> = {}): TaskSnapshot =>
  allTasks(buildView(evs([{ type: 'task', id: 'b1', kind: 'shell', title: 'npm run dev', status: 'running', ...over }])).blocks)[0]!
const panel = (snapshot: TaskSnapshot, control: typeof CONTROL | undefined = CONTROL) => (
  <TaskControlContext.Provider value={control}>
    <TaskPanel task={snapshot} />
  </TaskControlContext.Provider>
)
const output = (text: string, over: Partial<SessionTaskOutputResult> = {}): SessionTaskOutputResult => ({ output: text, total_bytes: text.length, truncated: false, ...over })
const reads = (): number => rpc.calls.filter((c) => c.method === 'session.task_output').length

beforeEach(async () => {
  resetSeq()
  rpc = new FakeRpc()
  setRpc(rpc)
  useUi.setState({ toasts: [] })
  await i18n.changeLanguage('en')
})
afterEach(() => {
  vi.useRealTimers()
  setRpc(null)
})

describe('stopping one task', () => {
  it('asks the node to stop that task and leaves the status to the agent', async () => {
    rpc.handlers['session.task_stop'] = () => ({})
    render(panel(task()))
    await userEvent.click(screen.getByRole('button', { name: 'Stop npm run dev' }))
    expect(rpc.calls).toEqual([{ nodeId: CONTROL.nodeId, method: 'session.task_stop', params: { session_id: 'sess_a', task_id: 'b1' } }])
    expect(screen.getByTestId('task')).toHaveAttribute('data-status', 'running')
    await waitFor(() => expect(screen.getByTestId('task-stop')).not.toHaveAttribute('aria-disabled', 'true'))
    expect(useUi.getState().toasts).toHaveLength(0)
  })

  it('says so when the task is already over', async () => {
    rpc.handlers['session.task_stop'] = () => {
      throw rpcError('not_found', undefined, 'task')
    }
    render(panel(task()))
    await userEvent.click(screen.getByTestId('task-stop'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['This task has already ended.']))
  })

  it('is offered for every kind while running, and never after the end or without support', () => {
    const { rerender } = render(panel(task({ kind: 'subagent' })))
    expect(screen.getByTestId('task-stop')).toBeInTheDocument()
    expect(screen.queryByTestId('task-output-toggle')).toBeNull()
    rerender(panel(task({ kind: 'subagent', status: 'completed' })))
    expect(screen.queryByTestId('task-stop')).toBeNull()
    rerender(
      <TaskControlContext.Provider value={undefined}>
        <TaskPanel task={task()} />
      </TaskControlContext.Provider>,
    )
    expect(screen.queryByTestId('task-stop')).toBeNull()
    expect(screen.queryByTestId('task-output-toggle')).toBeNull()
  })

  it('works from the list above the composer too', async () => {
    rpc.handlers['session.task_stop'] = () => ({})
    rpc.handlers['session.task_output'] = () => output('ready on :5173')
    render(
      <TaskControlContext.Provider value={CONTROL}>
        <BackgroundTasksChip tasks={[task()]} count={1} idle={false} />
      </TaskControlContext.Provider>,
    )
    await userEvent.click(screen.getByTestId('background-tasks-chip'))
    const row = await screen.findByTestId('background-task')
    await userEvent.click(within(row).getByTestId('task-output-toggle'))
    expect(await within(row).findByTestId('task-output-text')).toHaveTextContent('ready on :5173')
    await userEvent.click(within(row).getByTestId('task-stop'))
    expect(rpc.methods()).toContain('session.task_stop')
  })
})

describe('the output of a background command', () => {
  it('is read only when opened, as plain text, and says when it is just the tail', async () => {
    rpc.handlers['session.task_output'] = () => output('\u001b[32mready\u001b[0m in 300 ms\n', { total_bytes: 20480, truncated: true })
    render(panel(task()))
    expect(reads()).toBe(0)
    const toggle = screen.getByTestId('task-output-toggle')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await userEvent.click(toggle)
    expect((await screen.findByRole('region', { name: 'Output' })).textContent).toBe('ready in 300 ms\n')
    expect(screen.getByTestId('task-output-truncated')).toHaveTextContent('Showing the last 8 KiB of 20 KiB')
    await userEvent.click(toggle)
    expect(screen.queryByTestId('task-output')).toBeNull()
  })

  it('is read again while the task runs, once more at the end, and then no longer', async () => {
    vi.useFakeTimers()
    let n = 0
    rpc.handlers['session.task_output'] = () => output(`line ${++n}`)
    const { rerender } = render(panel(task()))
    fireEvent.click(screen.getByTestId('task-output-toggle'))
    await act(() => vi.advanceTimersByTimeAsync(0))
    expect(screen.getByTestId('task-output-text')).toHaveTextContent('line 1')
    await act(() => vi.advanceTimersByTimeAsync(TASK_OUTPUT_POLL_MS))
    expect(screen.getByTestId('task-output-text')).toHaveTextContent('line 2')
    rerender(panel(task({ status: 'completed' })))
    await act(() => vi.advanceTimersByTimeAsync(0))
    expect(screen.getByTestId('task-output-text')).toHaveTextContent('line 3')
    await act(() => vi.advanceTimersByTimeAsync(TASK_OUTPUT_POLL_MS * 3))
    expect(reads()).toBe(3)
  })

  it('keeps the text and tries again after a lost connection, but not when the node no longer has it', async () => {
    vi.useFakeTimers()
    const replies: Array<() => SessionTaskOutputResult> = [
      () => output('first'),
      () => {
        throw new RpcCallError('timeout', 'timeout')
      },
      () => output('second'),
      () => {
        throw rpcError('not_found', undefined, 'task')
      },
    ]
    rpc.handlers['session.task_output'] = () => replies.shift()!()
    render(panel(task()))
    fireEvent.click(screen.getByTestId('task-output-toggle'))
    await act(() => vi.advanceTimersByTimeAsync(0))
    await act(() => vi.advanceTimersByTimeAsync(TASK_OUTPUT_POLL_MS))
    expect(screen.getByTestId('task-output-text')).toHaveTextContent('first')
    expect(screen.getByTestId('task-output-error')).toBeInTheDocument()
    await act(() => vi.advanceTimersByTimeAsync(TASK_OUTPUT_POLL_MS))
    expect(screen.getByTestId('task-output-text')).toHaveTextContent('second')
    expect(screen.queryByTestId('task-output-error')).toBeNull()
    await act(() => vi.advanceTimersByTimeAsync(TASK_OUTPUT_POLL_MS * 4))
    expect(screen.getByTestId('task-output-error')).toHaveTextContent('The output is no longer available.')
    expect(reads()).toBe(4)
  })

  it('tells a silent command from one that has not printed yet', async () => {
    rpc.handlers['session.task_output'] = () => output('')
    const { rerender } = render(panel(task()))
    await userEvent.click(screen.getByTestId('task-output-toggle'))
    expect(await screen.findByTestId('task-output-empty')).toHaveTextContent('No output yet.')
    rerender(panel(task({ status: 'completed' })))
    await waitFor(() => expect(screen.getByTestId('task-output-empty')).toHaveTextContent('The command printed nothing.'))
  })
})
