import { act, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ev, evs, resetSeq } from '@/test/factories'
import { resetViewport, setViewport } from '@/test/viewport'
import type { PendingMessage } from '@/stores/drafts'
import type { Event, SessionEvent, ToolResultDetail } from '@/protocol'
import { usePrefs } from '@/stores/prefs'
import { useUi } from '@/stores/ui'
import { applyEvents, buildView } from '../reducer'
import { MessageList, OLDER_ROWS, retryableErrorKey, VIRTUALIZE_THRESHOLD, type MessageListProps } from './MessageList'

beforeEach(() => resetSeq())

function props(over: Partial<MessageListProps> = {}): MessageListProps {
  return {
    blocks: [],
    pending: [],
    hasMoreOlder: false,
    loadingOlder: false,
    onLoadOlder: () => {},
    deviceLabel: (id) => id,
    respondingIds: new Set(),
    onRespond: () => {},
    onRetryPending: () => {},
    onEditPending: () => {},
    onDeletePending: () => {},
    modelLabel: (id) => id,
    modeLabel: (id) => id,
    ...over,
  }
}

describe('MessageList', () => {
  it('three agents running in parallel each get their own block; their calls are not interleaved in the main stream', async () => {
    const user = userEvent.setup()
    const agent = (id: string, description: string) => ({ type: 'tool_call', id, name: 'Agent', category: 'subagent', title: description, input: { description }, detail: { description } }) as const
    const bash = (id: string, parent_id: string, command: string) => ({ type: 'tool_call', id, name: 'Bash', category: 'shell', title: command, input: { command }, detail: { command }, parent_id }) as const
    const view = buildView(
      evs([
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        agent('a2', 'Backend API'),
        agent('a3', 'Status sync'),
        { type: 'tool_result', id: 'a2', output: 'launched', is_error: false, detail: { background: true } },
        { type: 'tool_result', id: 'a3', output: 'launched', is_error: false, detail: { background: true } },
        bash('c1', 'a2', 'sed -n 1,10p a.ts'),
        bash('c2', 'a3', 'grep -n ship b.ts'),
        bash('c3', 'a2', 'cat c.ts'),
        { type: 'tool_result', id: 'c1', output: '', is_error: false },
        { type: 'tool_result', id: 'a3', output: 'Status sync **done**', is_error: false },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    // 主流里只有两个子 agent 块，子调用不单独成行
    const blocks = [...screen.getByTestId('message-list').querySelectorAll(':scope > div > div > [data-testid="tool-block"]')] as HTMLElement[]
    expect(blocks.map((b) => b.dataset.category)).toEqual(['subagent', 'subagent'])

    const [backend, status] = blocks as [HTMLElement, HTMLElement]
    expect(backend).toHaveAttribute('data-state', 'background')
    expect(within(backend).getByTestId('subagent-calls')).toHaveTextContent('2 tool calls')
    // 收起且还在跑：只露出最近的一次调用
    expect(within(backend).getByTestId('subagent-latest')).toHaveTextContent('cat c.ts')
    expect(within(backend).queryByText(/sed -n/)).toBeNull()

    expect(status).toHaveAttribute('data-state', 'done')
    expect(within(status).queryByTestId('subagent-latest')).toBeNull()
    await user.click(within(status).getByRole('button', { name: /Status sync/ }))
    expect(within(status).getByTestId('subagent-children')).toHaveTextContent('grep -n ship b.ts')
    expect(within(status).getByTestId('subagent-result')).toHaveTextContent('Status sync done')

    await user.click(within(backend).getByRole('button', { name: /Backend API/ }))
    const kids = within(backend).getAllByTestId('tool-block')
    expect(kids.map((k) => k.textContent)).toEqual([expect.stringContaining('sed -n 1,10p a.ts'), expect.stringContaining('cat c.ts')])
  })
  it('a background command says so and keeps spinning until its final result arrives', () => {
    const cmd = { type: 'tool_call', id: 'b', name: 'Bash', category: 'shell', title: 'cargo test', input: { command: 'cargo test', run_in_background: true }, detail: { command: 'cargo test' } } as const
    const launched = { type: 'tool_result', id: 'b', output: 'Command running in background with ID: b1.', is_error: false, detail: { background: true } } as const
    const { rerender } = render(<MessageList {...props({ blocks: buildView(evs([cmd, launched])).blocks })} />)
    const row = () => screen.getByTestId('tool-block')
    expect(row()).toHaveAttribute('data-state', 'background')
    expect(row()).toHaveTextContent('running in background')
    expect(within(row()).getByLabelText('Running')).toBeInTheDocument()
    const finished = { type: 'tool_result', id: 'b', output: 'Background command "cargo test" completed (exit code 101)', is_error: true, detail: { exit_code: 101 } } as const
    rerender(<MessageList {...props({ blocks: buildView(evs([cmd, launched, finished])).blocks })} />)
    expect(row()).toHaveAttribute('data-state', 'error')
    expect(row()).toHaveTextContent('exit 101')
    expect(row()).not.toHaveTextContent('running in background')
  })

  it('an answered question stays in the conversation with each question and its answer', () => {
    const view = buildView(
      evs([
        {
          type: 'permission',
          request_id: 'r1',
          kind: 'question',
          title: 'Agent has a question',
          detail: { questions: [{ id: 'q1', text: 'Which database?', choices: [{ id: 'sqlite', label: 'SQLite' }], free_text: true }] },
          options: [{ id: 'answer', label: 'Submit answers', kind: 'allow_once' }],
        },
        { type: 'permission_resolved', request_id: 'r1', option_id: 'answer', by_device: 'me', answers: { q1: 'sqlite' } },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks, deviceLabel: () => 'you' })} />)
    const card = screen.getByTestId('permission-card')
    expect(card).toHaveAttribute('data-state', 'resolved')
    expect(card).toHaveTextContent('Answered by you')
    expect(within(card).getByTestId('permission-answer')).toHaveTextContent('Which database?SQLite')
  })

  it('renders split automation references in replies only and copies the original Markdown', async () => {
    const user = userEvent.setup()
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue()
    const raw = '\uE200genui\uE202{"list_automations":{}}\uE201'
    const view = buildView(evs([
      { type: 'user_message', message_id: 'm1', content: raw, by_device: 'me' },
      { type: 'turn_start', turn_id: 1, message_id: 'm1' },
      { type: 'text_delta', text: raw.slice(0, 4) },
      { type: 'text_delta', text: raw.slice(4) },
      { type: 'text_done' },
      { type: 'turn_done', turn_id: 1, reason: 'completed' },
    ]))
    render(<MessageList {...props({ blocks: view.blocks })} />)
    expect(screen.getByText(raw)).toBeInTheDocument()
    expect(screen.getByTestId('message-assistant')).toHaveTextContent('Codex automation list')
    expect(screen.getByTestId('assistant-marker')).not.toHaveTextContent(raw)
    await user.click(screen.getByTestId('turn-copy'))
    expect(writeText).toHaveBeenCalledWith(raw)
  })

  it('each finished turn has a “copy” that takes all of that turn’s reply text (not the tools, not the previous turn)', async () => {
    const user = userEvent.setup()
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue()
    const view = buildView(
      evs([
        { type: 'user_message', message_id: 'm1', content: 'first', by_device: 'me' },
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'text_delta', text: 'old answer' },
        { type: 'text_done' },
        { type: 'turn_done', turn_id: 1, reason: 'completed' },
        { type: 'user_message', message_id: 'm2', content: 'second', by_device: 'me' },
        { type: 'turn_start', turn_id: 2, message_id: 'm2' },
        { type: 'text_delta', text: 'Part **one**' },
        { type: 'text_done' },
        { type: 'tool_call', id: 't1', name: 'Bash', category: 'shell', title: 'ls', input: { command: 'ls' }, detail: { command: 'ls' } },
        { type: 'tool_result', id: 't1', output: 'a\n', is_error: false },
        { type: 'text_delta', text: 'Part two' },
        { type: 'text_done' },
        { type: 'turn_done', turn_id: 2, reason: 'completed' },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    const copies = screen.getAllByTestId('turn-copy')
    expect(copies).toHaveLength(2)
    expect(copies[1]).toHaveAccessibleName('Copy this reply')
    await user.click(copies[1]!)
    expect(writeText).toHaveBeenCalledWith('Part **one**\n\nPart two')
    await user.click(copies[0]!)
    expect(writeText).toHaveBeenLastCalledWith('old answer')
    writeText.mockRestore()
  })

  describe('assistant reply copy button', () => {
    afterEach(resetViewport)

    function renderReply() {
      const view = buildView(evs([
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'text_delta', text: 'Done: **ok**' },
        { type: 'text_done' },
        { type: 'turn_done', turn_id: 1, reason: 'completed' },
      ]))
      render(<MessageList {...props({ blocks: view.blocks })} />)
      return within(screen.getByTestId('message-assistant'))
    }

    it.each(['phone', 'phone-landscape'] as const)('hides Copy Markdown on %s and keeps the whole-turn copy button', (viewport) => {
      setViewport(viewport, { hover: false })
      const reply = renderReply()
      expect(reply.queryByRole('button', { name: 'Copy Markdown' })).toBeNull()
      expect(screen.getByTestId('turn-copy')).toBeInTheDocument()
    })

    it('keeps Copy Markdown visible on tablets without hover', () => {
      setViewport('tablet', { hover: false })
      const reply = renderReply()
      expect(reply.getByRole('button', { name: 'Copy Markdown' })).toHaveClass('[@media(hover:none)]:opacity-100')
    })
  })

  it('renders the event stream: user bubble, thinking, markdown reply, tool block with output, usage footer', async () => {
    const view = buildView(
      evs([
        { type: 'user_message', message_id: 'm1', content: 'run echo', by_device: 'me' },
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'thinking_delta', text: 'hmm' },
        { type: 'thinking_done', duration_ms: 3000 },
        { type: 'text_delta', text: 'Done: **ok**' },
        { type: 'text_done' },
        { type: 'tool_call', id: 't1', name: 'Bash', category: 'shell', title: 'echo hi', input: { command: 'echo hi' }, detail: { command: 'echo hi' } },
        { type: 'tool_output_delta', id: 't1', text: 'hi\n' },
        { type: 'tool_result', id: 't1', output: 'hi\n', is_error: false, detail: { exit_code: 0 } },
        { type: 'turn_done', turn_id: 1, reason: 'completed', usage: { input_tokens: 1200, output_tokens: 340, cost_usd: 0.02, duration_ms: 4200, model: 'mock-large' } },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    expect(screen.getByTestId('message-user')).toHaveTextContent('run echo')
    expect(screen.getByTestId('thinking-block')).toHaveTextContent('Thought for 3 s')
    const reply = screen.getByTestId('message-assistant')
    expect(within(reply).getByText('ok').tagName).toBe('STRONG')
    const tool = screen.getByTestId('tool-block')
    expect(tool).toHaveAttribute('data-category', 'shell')
    // 收起的一行是命令本身（图标已经说明是命令，不带 `$ `）；展开后的命令块才带
    expect(within(tool).getByRole('button', { expanded: false })).toHaveTextContent(/^echo hi$/)
    // 命令块默认收起，点标题行才展开
    expect(screen.queryByTestId('tool-output')).toBeNull()
    await userEvent.click(within(tool).getByRole('button', { expanded: false }))
    expect(screen.getByTestId('tool-output')).toHaveTextContent('hi')
    // 展开后有完整的命令和复制按钮
    expect(screen.getByTestId('tool-command')).toHaveTextContent('$ echo hi')
    expect(within(screen.getByTestId('tool-command')).getByRole('button', { name: 'Copy command' })).toBeInTheDocument()
    const usage = screen.getByTestId('turn-usage')
    expect(usage).toHaveTextContent('mock-large')
    expect(usage).toHaveTextContent('1.2k in')
    expect(usage).toHaveTextContent('340 out')
    expect(usage).toHaveTextContent('$0.02')
  })

  it('shows a small badge when the node truncated a tool output (and when live output was cut)', () => {
    const tool = (detail: Record<string, unknown>) =>
      buildView(
        evs([
          { type: 'tool_call', id: 't1', name: 'Bash', category: 'shell', title: 'cat big.log', input: { command: 'cat big.log' }, detail: { command: 'cat big.log' } },
          { type: 'tool_result', id: 't1', output: 'head\n…[truncated 236000 bytes]\ntail', is_error: false, detail: { exit_code: 0, ...detail } },
        ]),
      )
    const { rerender } = render(<MessageList {...props({ blocks: tool({ output_truncated_bytes: 236000 }).blocks })} />)
    expect(screen.getByTestId('tool-truncated')).toHaveTextContent(/236[,.\s]?000 bytes|236000/)
    expect(screen.queryByTestId('tool-live-truncated')).toBeNull()
    rerender(<MessageList {...props({ blocks: tool({ live_output_truncated: true }).blocks })} />)
    expect(screen.queryByTestId('tool-truncated')).toBeNull()
    expect(screen.getByTestId('tool-live-truncated')).toHaveTextContent('Live output truncated')
    rerender(<MessageList {...props({ blocks: tool({ output_truncated_bytes: 5, live_output_truncated: true }).blocks })} />)
    expect(screen.getByTestId('tool-truncated')).toBeInTheDocument()
    expect(screen.getByTestId('tool-live-truncated')).toBeInTheDocument()
    rerender(<MessageList {...props({ blocks: tool({}).blocks })} />)
    expect(screen.queryByTestId('tool-truncated')).toBeNull()
    expect(screen.queryByTestId('tool-live-truncated')).toBeNull()
  })

  it('omits usage fields the agent did not report', () => {
    const view = buildView(evs([{ type: 'turn_done', turn_id: 1, reason: 'completed', usage: { duration_ms: 0 } }]))
    render(<MessageList {...props({ blocks: view.blocks })} />)
    expect(screen.queryByTestId('turn-usage')).toBeNull()
  })

  it('renders pending user messages with an unsent badge and retry / edit / delete', async () => {
    const user = userEvent.setup()
    const onRetry = vi.fn()
    const onEdit = vi.fn()
    const onDelete = vi.fn()
    const pending: PendingMessage[] = [{ messageId: 'u1', content: 'written offline', createdAt: 1, state: 'unsent' }]
    render(<MessageList {...props({ pending, onRetryPending: onRetry, onEditPending: onEdit, onDeletePending: onDelete })} />)
    const bubble = screen.getByTestId('message-user')
    expect(bubble).toHaveAttribute('data-state', 'unsent')
    expect(screen.getByTestId('message-unsent-badge')).toHaveTextContent('Not sent')
    await user.click(screen.getByTestId('message-retry'))
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    await user.click(screen.getByRole('button', { name: 'Delete' }))
    expect(onRetry).toHaveBeenCalledWith('u1')
    expect(onEdit).toHaveBeenCalledWith('u1')
    expect(onDelete).toHaveBeenCalledWith('u1')
  })

  it('labels a message the daemon queued for the next turn', () => {
    render(<MessageList {...props({ pending: [{ messageId: 'q1', content: 'next', createdAt: 1, state: 'queued' }] })} />)
    expect(screen.getByTestId('message-queued')).toHaveTextContent('after this turn ends')
  })

  it('renders a settings_changed system line and the plan card', () => {
    const view = buildView(
      [ev({ type: 'plan', entries: [{ content: 'step', status: 'in_progress' }] }), ev({ type: 'settings_changed', settings: { model: 'mock-small' } })],
      { model: 'mock-large' },
    )
    render(<MessageList {...props({ blocks: view.blocks, modelLabel: (id) => (id === 'mock-small' ? 'Mock Small' : id) })} />)
    expect(screen.getByTestId('plan-card')).toHaveTextContent('step')
    expect(screen.getByTestId('system-line')).toHaveTextContent('Model switched to Mock Small')
  })

  it('shows a permission card in the stream and wires the response callback', async () => {
    const user = userEvent.setup()
    const onRespond = vi.fn()
    const view = buildView(
      evs([{ type: 'permission', request_id: 'r1', kind: 'tool', title: 'Run command', detail: {}, options: [{ id: 'allow', label: 'Allow', kind: 'allow_once' }] }]),
    )
    render(<MessageList {...props({ blocks: view.blocks, onRespond })} />)
    await user.click(screen.getByTestId('permission-option-allow'))
    expect(onRespond).toHaveBeenCalledWith({ request_id: 'r1', option_id: 'allow', message: undefined })
  })

  it('offers loading earlier messages', async () => {
    const user = userEvent.setup()
    const onLoadOlder = vi.fn()
    render(<MessageList {...props({ hasMoreOlder: true, onLoadOlder })} />)
    await user.click(screen.getByTestId('load-older'))
    expect(onLoadOlder).toHaveBeenCalled()
  })

  describe('loading an earlier batch', () => {
    const message = (seq: number) => ev({ type: 'user_message', message_id: String(seq), content: `msg ${seq}`, by_device: 'me' }, { seq })
    const messages = (from: number, count: number) => Array.from({ length: count }, (_, i) => message(from + i))
    const task = (seq: number) => ev({ type: 'task', id: 'reports', kind: 'subagent', title: 'Reports', status: 'running' }, { seq })
    const show = (events: SessionEvent[], over: Partial<MessageListProps> = {}) => (
      <MessageList {...props({ blocks: buildView(events).blocks, oldestSeq: events[0]!.seq, hasMoreOlder: true, ...over })} />
    )

    it('has enough once the batch shows OLDER_ROWS rows, however many events that takes', async () => {
      const onLoadOlder = vi.fn<MessageListProps['onLoadOlder']>()
      render(show([message(900)], { onLoadOlder }))
      await userEvent.setup().click(screen.getByTestId('load-older'))
      const enough = onLoadOlder.mock.calls[0]![0]
      expect(enough(messages(1, OLDER_ROWS))).toBe(true)
      expect(enough(messages(1, OLDER_ROWS - 1))).toBe(false)
      // 同一个任务的几百个进度快照只有一行；一段连续的步骤收成一行摘要
      expect(enough(Array.from({ length: 200 }, (_, i) => task(i + 1)))).toBe(false)
      const steps = Array.from({ length: 60 }, (_, i) => ev({ type: 'tool_call', id: `t${i}`, name: 'Bash', title: 'ls', category: 'shell', input: {} }, { seq: i + 1 }))
      expect(enough(steps)).toBe(false)
      act(() => usePrefs.setState({ toolSteps: 'all' }))
      await userEvent.setup().click(screen.getByTestId('load-older'))
      expect(onLoadOlder.mock.calls[1]![0](steps)).toBe(true)
      act(() => usePrefs.setState({ toolSteps: 'grouped' }))
    })

    it('says so when a whole batch merged into existing rows, and only then', async () => {
      const notices = () => useUi.getState().toasts.filter((x) => /merged into existing messages/.test(x.text))
      const { rerender } = render(show([task(402)]))
      const click = () => userEvent.setup().click(screen.getByTestId('load-older'))
      await click()
      // 请求失败，或者只是末尾来了新消息：起点没动，不提示
      rerender(show([task(402), message(403)]))
      expect(notices()).toHaveLength(0)
      rerender(show([task(202), task(402), message(403)]))
      expect(notices()).toHaveLength(1)
      useUi.getState().dismiss(notices()[0]!.id)
      await click()
      rerender(show([message(2), task(202), task(402), message(403)]))
      expect(screen.getByText('msg 2')).toBeVisible()
      expect(notices()).toHaveLength(0)
      expect(screen.queryByTestId('new-messages')).toBeNull()
      await click()
      rerender(show([task(1), message(2), task(202), task(402), message(403)], { hasMoreOlder: false }))
      expect(notices()).toHaveLength(0)
    })

    describe('scroll position', () => {
      // jsdom 不排版：每行算 50px，视口 400px
      let el: HTMLElement
      beforeEach(() => {
        const isList = (x: Element): boolean => x instanceof HTMLElement && x.dataset.testid === 'message-list'
        vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
          return isList(this) ? 400 : 0
        })
        vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
          return isList(this) ? this.querySelectorAll('[data-index]').length * 50 : 0
        })
      })
      afterEach(() => vi.restoreAllMocks())
      const scrollTo = (top: number) => {
        el = screen.getByTestId('message-list')
        el.scrollTop = top
        fireEvent.scroll(el)
      }

      it('a click shows the screenful right above what was on top, with that row still in view', async () => {
        const { rerender } = render(show(messages(100, 20)))
        scrollTo(150)
        await userEvent.setup().click(screen.getByTestId('load-older'))
        rerender(show(messages(70, 50)))
        // 上面多出 30 行（1500px），原来的第一行留在视口底部
        expect(el.scrollTop).toBe(1500 - 400 + 96)
      })

      it('a click whose batch is shorter than the screen shows it from its start', async () => {
        const { rerender } = render(show(messages(100, 20)))
        scrollTo(150)
        await userEvent.setup().click(screen.getByTestId('load-older'))
        rerender(show(messages(97, 23)))
        expect(el.scrollTop).toBe(0)
      })

      it('scrolling away after a click keeps the reading position instead', async () => {
        const { rerender } = render(show(messages(100, 20)))
        scrollTo(150)
        await userEvent.setup().click(screen.getByTestId('load-older'))
        scrollTo(300)
        rerender(show(messages(70, 50)))
        expect(el.scrollTop).toBe(300 + 30 * 50)
      })

      it('loading by scrolling to the top keeps the reading position, even while new messages arrive at the end', () => {
        const onLoadOlder = vi.fn()
        const { rerender } = render(show(messages(100, 20), { onLoadOlder }))
        scrollTo(100)
        expect(onLoadOlder).toHaveBeenCalledTimes(1)
        rerender(show(messages(100, 24), { onLoadOlder, loadingOlder: true }))
        expect(el.scrollTop).toBe(100)
        scrollTo(80)
        expect(onLoadOlder).toHaveBeenCalledTimes(1)
        rerender(show(messages(70, 54), { onLoadOlder }))
        expect(el.scrollTop).toBe(80 + 30 * 50)
      })
    })
  })

  it('a long (virtualized) session puts its rows after the “load older” button, not on top of it', () => {
    // 行容器在滚动内容里往下挪了 60px（顶部留白 + 按钮）：第一行在容器里从 0 开始，不再从滚动内容的顶端开始
    const offset = vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === 'message-rows' ? 60 : 0
    })
    // 滚动框要有大小，virtualizer 才会画出行
    const height = vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
      return this instanceof HTMLElement && this.dataset.testid === 'message-list' ? 600 : 0
    })
    const width = vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(function (this: Element) {
      return this instanceof HTMLElement && this.dataset.testid === 'message-list' ? 800 : 0
    })
    // 每行量出来 50px 高
    const rowHeight = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.dataset.index !== undefined ? 50 : 0
    })
    try {
      const view = buildView(evs(Array.from({ length: VIRTUALIZE_THRESHOLD + 5 }, (_, i) => ({ type: 'user_message' as const, message_id: `m${i}`, content: `msg ${i}`, by_device: 'me' }))))
      render(<MessageList {...props({ blocks: view.blocks, hasMoreOlder: true })} />)
      const rows = screen.getByTestId('message-rows')
      const older = screen.getByTestId('load-older')
      expect(older.compareDocumentPosition(rows) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      expect(rows.contains(older)).toBe(false)
      // 行在自己的容器里从 0 开始排：第 i 行在 i × 50px，不再多出容器的偏移（否则第一行会画在按钮上面、最后一行压住底部留白）
      const placed = [...rows.querySelectorAll<HTMLElement>('[data-index]')].slice(0, 3).map((r) => [r.dataset.index, r.style.transform])
      expect(placed).toEqual([
        ['0', 'translateY(0px)'],
        ['1', 'translateY(50px)'],
        ['2', 'translateY(100px)'],
      ])
    } finally {
      offset.mockRestore()
      height.mockRestore()
      width.mockRestore()
      rowHeight.mockRestore()
    }
  })

  it('keeps small sessions fully rendered (virtualization starts only past the threshold)', () => {
    const view = buildView(evs(Array.from({ length: VIRTUALIZE_THRESHOLD - 1 }, (_, i) => ({ type: 'user_message' as const, message_id: `m${i}`, content: `msg ${i}`, by_device: 'me' }))))
    render(<MessageList {...props({ blocks: view.blocks })} />)
    expect(screen.getAllByTestId('message-user')).toHaveLength(VIRTUALIZE_THRESHOLD - 1)
  })

  describe('retry button for recoverable errors', () => {
    it('is shown on the latest recoverable error and calls onRetryTurn', async () => {
      const user = userEvent.setup()
      const onRetryTurn = vi.fn()
      const view = buildView(evs([{ type: 'user_message', message_id: 'm1', content: 'go', by_device: 'me' }, { type: 'error', code: 'agent_crashed', message: 'crashed', recoverable: true }]))
      render(<MessageList {...props({ blocks: view.blocks, onRetryTurn })} />)
      await user.click(screen.getByRole('button', { name: 'Retry' }))
      expect(onRetryTurn).toHaveBeenCalledTimes(1)
    })

    it('is not shown for unrecoverable errors, for old errors, or without a handler', () => {
      const old = buildView(
        evs([
          { type: 'error', code: 'a', message: 'old', recoverable: true },
          { type: 'user_message', message_id: 'm2', content: 'again', by_device: 'me' },
        ]),
      )
      const { rerender } = render(<MessageList {...props({ blocks: old.blocks, onRetryTurn: () => {} })} />)
      expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull() // 之后有新的用户消息
      const fatal = buildView(evs([{ type: 'error', code: 'b', message: 'fatal', recoverable: false }]))
      rerender(<MessageList {...props({ blocks: fatal.blocks, onRetryTurn: () => {} })} />)
      expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull()
      const ok = buildView(evs([{ type: 'error', code: 'c', message: 'again', recoverable: true }]))
      rerender(<MessageList {...props({ blocks: ok.blocks })} />)
      expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull()
    })

    it('retryableErrorKey picks only the last recoverable error that nothing follows', () => {
      const v = buildView(evs([{ type: 'error', code: 'a', message: 'one', recoverable: true }, { type: 'error', code: 'b', message: 'two', recoverable: true }]))
      expect(retryableErrorKey(v.blocks)).toBe(v.blocks.at(-1)!.key)
      expect(retryableErrorKey([])).toBeNull()
    })
  })

  it('an allowed tool approval merges into the call it approved: one row with a mark at the end, the sentence first when expanded', async () => {
    const ask = (id: string, command: string): Event => ({
      type: 'permission', request_id: id, kind: 'tool', title: 'Run command',
      detail: { tool: { tool: 'Bash', category: 'shell', input: { command } } },
      options: [{ id: 'allow', label: 'Allow', kind: 'allow_once' }, { id: 'allow_session', label: 'Allow for this session', kind: 'allow_always' }, { id: 'deny', label: 'Deny', kind: 'reject_once' }],
    })
    const call = (id: string, command: string): Event => ({ type: 'tool_call', id, name: 'Bash', title: command, category: 'shell', input: { command }, detail: { command } })
    const view = buildView(
      evs([
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        ask('r1', 'echo hi'),
        { type: 'permission_resolved', request_id: 'r1', option_id: 'allow_session', by_device: 'me', message: 'go ahead' },
        call('c1', 'echo hi'),
        { type: 'tool_result', id: 'c1', output: 'hi', is_error: false, detail: { exit_code: 0 } },
        // 拒绝的照旧单独一行
        ask('r2', 'rm -rf /'),
        { type: 'permission_resolved', request_id: 'r2', option_id: 'deny', by_device: 'me' },
        // 配不上调用的允许也照旧
        ask('r3', 'ls'),
        { type: 'permission_resolved', request_id: 'r3', option_id: 'allow', by_device: 'me' },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks, deviceLabel: () => 'you' })} />)
    const tool = screen.getByTestId('tool-block')
    const mark = within(tool).getByTestId('permission-card')
    expect(mark).toHaveAttribute('data-state', 'resolved')
    expect(mark).toHaveAttribute('data-option', 'allow_session')
    expect(mark).toHaveAttribute('title', 'Allowed by you (Allow for this session)')
    expect(mark).toHaveTextContent('Allowed for the session')
    // 读屏读整句
    expect(within(tool).getByRole('button', { expanded: false })).toHaveAccessibleName(/Allowed by you \(Allow for this session\)/)
    const rows = screen.getAllByTestId('permission-card')
    expect(rows).toHaveLength(3)
    expect(rows[1]).toHaveTextContent('Denied by you')
    expect(rows[2]).toHaveTextContent('Run command — Allowed by you (Allow)')
    await userEvent.click(within(tool).getByRole('button', { expanded: false }))
    const note = within(tool).getByTestId('tool-approval')
    expect(note).toHaveTextContent('Allowed by you (Allow for this session)')
    expect(within(note).getByTestId('permission-message')).toHaveTextContent('go ahead')
    expect(note.compareDocumentPosition(within(tool).getByTestId('tool-command')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  it('passes the dangerous-mode flag to mode_change permission cards', () => {
    const view = buildView(
      evs([{ type: 'permission', request_id: 'r9', kind: 'mode_change', title: 'Switch', detail: { mode: 'yolo' }, options: [{ id: 'allow', label: 'Allow', kind: 'allow_once' }] }]),
    )
    render(<MessageList {...props({ blocks: view.blocks, modeLabel: () => 'YOLO', isDangerousMode: (id) => id === 'yolo' })} />)
    expect(screen.getByTestId('permission-card')).toHaveAttribute('data-danger', 'true')
  })
})

describe('shell command block', () => {
  it('keeps a long command whole when expanded (the title line truncates it) and copies the command without the `$ `', async () => {
    const command = 'sed -n 520,659p lib/analytics.ts; sed -n 225,270p lib/analytics.ts; grep -n "AppState\\|background" lib/analytics.ts lib/appLifecycle.ts | head -30'
    const writeText = vi.fn(() => Promise.resolve())
    const user = userEvent.setup()
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    const view = buildView(
      evs([
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'tool_call', id: 't1', name: 'Bash', category: 'shell', title: 'Read track()', input: { command }, detail: { command } },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    const tool = screen.getByTestId('tool-block')
    expect(within(tool).getByTitle(command)).toBeInTheDocument()
    await user.click(within(tool).getByRole('button', { expanded: false }))
    expect(screen.getByTestId('tool-command')).toHaveTextContent(command)
    // 还在跑、没有输出：只有命令，没有空的输出区
    expect(screen.queryByTestId('tool-output')).toBeNull()
    await user.click(screen.getByRole('button', { name: 'Copy command' }))
    expect(writeText).toHaveBeenCalledWith(command)
  })

  it('uses the agent’s own description of the command as the collapsed title, and still shows the command when expanded', async () => {
    const user = userEvent.setup()
    const view = buildView(
      evs([
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'tool_call', id: 't1', name: 'Bash', category: 'shell', title: 'ls -la', input: { command: 'ls -la', description: 'List the files' }, detail: { command: 'ls -la' } },
        { type: 'tool_result', id: 't1', output: 'a\nb\n', is_error: false, detail: { exit_code: 0 } },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    const tool = screen.getByTestId('tool-block')
    expect(tool).toHaveTextContent('List the files')
    expect(tool).not.toHaveTextContent('$ ls -la')
    await user.click(within(tool).getByRole('button', { expanded: false }))
    expect(screen.getByTestId('tool-command')).toHaveTextContent('$ ls -la')
    expect(screen.getByTestId('tool-output')).toHaveTextContent('a b')
  })

  it('adds a centred system line where the agent started a turn by itself (a background task finished); a turn for a user message gets none', () => {
    const view = buildView(
      evs([
        { type: 'user_message', message_id: 'm1', content: 'start the build', by_device: 'me' },
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'text_delta', text: 'Started in the background.' },
        { type: 'text_done' },
        { type: 'turn_done', turn_id: 1, reason: 'completed' },
        { type: 'turn_start', turn_id: 2, message_id: '' },
        { type: 'text_delta', text: 'The build finished.' },
        { type: 'text_done' },
        { type: 'turn_done', turn_id: 2, reason: 'completed' },
      ]),
    )
    render(<MessageList {...props({ blocks: view.blocks })} />)
    // 只有 agent 自己开的那一轮有提示，且它在这一轮的回复前面；普通 turn 的分隔线不变（没有文字）
    const line = screen.getByTestId('agent-turn-start')
    expect(line).toHaveTextContent('Background task finished — the agent continued')
    expect(screen.getAllByTestId('agent-turn-start')).toHaveLength(1)
    const reply = screen.getByText('The build finished.')
    expect(line.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(screen.getAllByTestId('message-user')).toHaveLength(1)
    expect(screen.getByText('Started in the background.')).toBeInTheDocument()
  })

  describe('task, notice and activity', () => {
    const workflowCall = { type: 'tool_call', id: 'wf', name: 'Workflow', category: 'subagent', title: 'Workflow: review', input: { workflow: 'review' } } as const
    const task = (over: Partial<Extract<Event, { type: 'task' }>> = {}): Event => ({
      type: 'task',
      id: 'task-1',
      kind: 'workflow',
      tool_id: 'wf',
      title: 'review',
      status: 'running',
      phases: [{ index: 0, title: 'Scan' }],
      agents: [{ index: 0, label: 'scanner', state: 'running', phase_index: 0 }],
      ...over,
    })

    it('draws a task’s progress right under the tool line that started it, and updates it as snapshots arrive', () => {
      const first = buildView(evs([{ type: 'turn_start', turn_id: 1, message_id: 'm1' }, workflowCall, { type: 'tool_result', id: 'wf', output: 'started', is_error: false, detail: { background: true } }, task()]))
      const { rerender } = render(<MessageList {...props({ blocks: first.blocks })} />)
      const tool = screen.getByTestId('tool-block')
      const progress = screen.getByTestId('task')
      expect(tool.compareDocumentPosition(progress) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      expect(screen.getAllByTestId('task')).toHaveLength(1)
      expect(screen.getByTestId('task-status')).toHaveTextContent('Running')
      expect(screen.getByTestId('task-agent')).toHaveAttribute('data-state', 'running')

      const done = applyEvents(first, [ev(task({ status: 'completed', agents: [{ index: 0, label: 'scanner', state: 'done', phase_index: 0 }] }))])
      rerender(<MessageList {...props({ blocks: done.blocks })} />)
      expect(screen.getAllByTestId('task')).toHaveLength(1)
      expect(screen.getByTestId('task-status')).toHaveTextContent('Completed')
    })

    it('a tool call with no input and no output has nothing to expand; with input it shows it', async () => {
      const call = { type: 'tool_call', id: 'srv_1', name: 'advisor', category: 'other', title: 'Advisor', input: {} } as const
      const done = { type: 'tool_result', id: 'srv_1', output: null, is_error: false } as const
      const { rerender } = render(<MessageList {...props({ blocks: buildView(evs([call, done])).blocks })} />)
      const row = screen.getByTestId('tool-block')
      expect(row).toHaveAttribute('data-state', 'done')
      expect(within(row).getByRole('button')).toBeDisabled()
      rerender(<MessageList {...props({ blocks: buildView(evs([{ ...call, input: { q: 1 } }, done])).blocks })} />)
      const btn = within(screen.getByTestId('tool-block')).getByRole('button')
      expect(btn).toBeEnabled()
      await userEvent.setup().click(btn)
      expect(screen.getByTestId('tool-block')).toHaveTextContent('"q": 1')
    })

    // 真实录制里 Workflow 的调用结果是「Workflow launched in background. Task ID: …」、不带 background 标记
    const realWorkflowCall = { type: 'tool_call', id: 'toolu_wf', name: 'Workflow', category: 'other', title: 'Run workflow: alpha-beta', input: { script: 'x' } } as const
    const realLaunch = { type: 'tool_result', id: 'toolu_wf', output: 'Workflow launched in background. Task ID: whvf25gph', is_error: false } as const
    const realTask = (status: 'running' | 'completed' | 'failed'): Event => ({ type: 'task', id: 'whvf25gph', kind: 'workflow', tool_id: 'toolu_wf', title: 'alpha-beta', status, phases: [], agents: [] })

    it('a Workflow call whose launch result is not marked background says so while its task runs, and is done when the task completes', () => {
      const running = buildView(evs([realWorkflowCall, realLaunch, realTask('running')]))
      const { rerender } = render(<MessageList {...props({ blocks: running.blocks })} />)
      const row = () => screen.getByTestId('tool-block')
      expect(row()).toHaveAttribute('data-state', 'background')
      expect(row()).toHaveTextContent('running in background')
      expect(within(row()).getByLabelText('Running')).toBeInTheDocument()

      rerender(<MessageList {...props({ blocks: applyEvents(running, [ev(realTask('completed'))]).blocks })} />)
      expect(row()).toHaveAttribute('data-state', 'done')
      expect(row()).not.toHaveTextContent('running in background')
      expect(within(row()).queryByLabelText('Running')).toBeNull()

      const failed = buildView(evs([realWorkflowCall, realLaunch, realTask('running'), realTask('failed')]))
      rerender(<MessageList {...props({ blocks: failed.blocks })} />)
      expect(row()).toHaveAttribute('data-state', 'error')
      expect(row()).toHaveTextContent('failed')
    })

    it('a running task nobody can advance (tasksLive false) leaves the tool line stopped, not spinning', () => {
      const view = buildView(evs([realWorkflowCall, realLaunch, realTask('running')]))
      render(<MessageList {...props({ blocks: view.blocks, tasksLive: false })} />)
      const row = screen.getByTestId('tool-block')
      expect(row).toHaveAttribute('data-state', 'stopped')
      expect(row).not.toHaveTextContent('running in background')
      expect(within(row).queryByLabelText('Running')).toBeNull()
    })

    it('a sub-agent started by spawnAgent (immediate result, status only in the task) stays running in the background until its task ends', () => {
      const spawn = { type: 'tool_call', id: 'call_1', name: 'spawnAgent', category: 'subagent', title: 'Start sub-agent pong', input: {} } as const
      const result = { type: 'tool_result', id: 'call_1', output: 'Started sub-agent pong (fixture-model-sub)', is_error: false } as const
      const child = (status: 'running' | 'completed'): Event => ({ type: 'task', id: 'child', kind: 'subagent', tool_id: 'call_1', title: 'pong', status })
      const first = buildView(evs([spawn, result, child('running')]))
      const { rerender } = render(<MessageList {...props({ blocks: first.blocks })} />)
      const row = () => screen.getByTestId('tool-block')
      expect(row()).toHaveAttribute('data-category', 'subagent')
      expect(row()).toHaveAttribute('data-state', 'background')
      expect(row()).toHaveTextContent('running in background')
      // 立刻返回的那条结果只是「已启动」，不当作子 agent 的总结
      expect(screen.queryByTestId('subagent-result')).toBeNull()

      rerender(<MessageList {...props({ blocks: applyEvents(first, [ev(child('completed'))]).blocks })} />)
      expect(row()).toHaveAttribute('data-state', 'done')
      expect(row()).not.toHaveTextContent('running in background')
      // 子 agent 又收到新输入、回到运行中
      rerender(<MessageList {...props({ blocks: applyEvents(applyEvents(first, [ev(child('completed'))]), [ev(child('running'))]).blocks })} />)
      expect(row()).toHaveAttribute('data-state', 'background')
    })

    it('a task whose tool call is not loaded gets its own block where it first appeared', () => {
      const view = buildView(evs([{ type: 'text_delta', text: 'before' }, task({ tool_id: 'not-loaded' }), { type: 'text_delta', text: 'after' }]))
      render(<MessageList {...props({ blocks: view.blocks })} />)
      const rows = [...screen.getByTestId('message-list').querySelectorAll(':scope > div > div')]
      expect(rows.map((r) => (r.querySelector('[data-testid]') as HTMLElement | null)?.dataset.testid)).toEqual(['message-assistant', 'task', 'message-assistant'])
    })

    it('shows a snapshot stuck on running as stopped unless tasksLive says something may still be running it', () => {
      const view = buildView(evs([workflowCall, task()]))
      const { rerender } = render(<MessageList {...props({ blocks: view.blocks, tasksLive: false })} />)
      expect(screen.getByTestId('task')).toHaveAttribute('data-status', 'stopped')
      rerender(<MessageList {...props({ blocks: view.blocks, tasksLive: true })} />)
      expect(screen.getByTestId('task')).toHaveAttribute('data-status', 'running')
    })

    it('notices are lines in the stream; command output is a block; nothing looks like an error', () => {
      const view = buildView(
        evs([
          { type: 'notice', code: 'model_fallback', level: 'warning', message: 'overloaded', model_from: 'mock-large', model_to: 'mock-small' },
          { type: 'notice', code: 'command_output', level: 'info', message: 'Context: 6%' },
          { type: 'notice', code: 'agent_notice', level: 'info', message: 'Heads up' },
        ]),
      )
      render(<MessageList {...props({ blocks: view.blocks, modelLabel: (id) => id.replace('mock-', 'Mock ') })} />)
      const lines = screen.getAllByTestId('notice')
      expect(lines.map((l) => l.textContent)).toEqual(['Model switched from Mock large to Mock small — overloaded', 'Heads up'])
      expect(screen.getByTestId('notice-command-output')).toHaveTextContent('Context: 6%')
      expect(screen.queryByTestId('error-block')).toBeNull()
    })

    it('shows the activity line last while one is given, and not otherwise', () => {
      const view = buildView(evs([{ type: 'user_message', message_id: 'm1', content: 'go', by_device: 'me' }, { type: 'turn_start', turn_id: 1, message_id: 'm1' }, { type: 'activity', state: 'compacting' }]))
      const { rerender } = render(<MessageList {...props({ blocks: view.blocks, activity: view.activity })} />)
      const rows = [...screen.getByTestId('message-list').querySelectorAll(':scope > div > div')]
      expect(rows.at(-1)).toContainElement(screen.getByTestId('activity'))
      expect(screen.getByTestId('activity')).toHaveTextContent('Compacting context…')
      rerender(<MessageList {...props({ blocks: view.blocks, activity: null })} />)
      expect(screen.queryByTestId('activity')).toBeNull()
    })
  })

  describe('possibly undelivered messages', () => {
    const view = () =>
      buildView(
        evs([
          { type: 'user_message', message_id: 'm1', content: 'first', by_device: 'me' },
          { type: 'user_message', message_id: 'm2', content: 'steer it', by_device: 'me' },
          { type: 'message_delivery', message_id: 'm2', state: 'uncertain' },
          { type: 'turn_done', turn_id: 1, reason: 'error' },
        ]),
      )

    it('marks only that message and offers “Send again”, which hands over that message', async () => {
      const user = userEvent.setup()
      const onResendMessage = vi.fn()
      render(<MessageList {...props({ blocks: view().blocks, onResendMessage })} />)
      const bubbles = screen.getAllByTestId('message-user')
      expect(bubbles.map((b) => b.getAttribute('data-delivery'))).toEqual([null, 'uncertain'])
      expect(within(bubbles[0]!).queryByTestId('message-delivery-uncertain')).toBeNull()
      const note = within(bubbles[1]!).getByTestId('message-delivery-uncertain')
      expect(note).toHaveTextContent('May not have been delivered')
      await user.click(within(note).getByRole('button', { name: 'Send again' }))
      expect(onResendMessage).toHaveBeenCalledTimes(1)
      expect(onResendMessage.mock.calls[0]![0]).toMatchObject({ messageId: 'm2', content: 'steer it' })
    })

    it('offers one resend for an opening message whose turn hit a usage limit', async () => {
      const user = userEvent.setup()
      const onResendMessage = vi.fn()
      const onRetryTurn = vi.fn()
      const blocks = buildView(evs([
        { type: 'user_message', message_id: 'm1', content: 'opening message', by_device: 'me' },
        { type: 'turn_start', turn_id: 1, message_id: 'm1' },
        { type: 'error', code: 'usage_limit', message: 'Usage limit reached', recoverable: true, resets_at_ms: Date.now() + 60_000 },
        { type: 'message_delivery', message_id: 'm1', state: 'uncertain' },
        { type: 'turn_done', turn_id: 1, reason: 'error' },
      ])).blocks
      const { rerender } = render(<MessageList {...props({ blocks, onResendMessage, onRetryTurn })} />)
      expect(screen.getByText('Usage limit reached')).toBeVisible()
      expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull()
      await user.click(screen.getByRole('button', { name: 'Send again' }))
      expect(onResendMessage).toHaveBeenCalledTimes(1)
      expect(onResendMessage.mock.calls[0]![0]).toMatchObject({ messageId: 'm1' })
      expect(onRetryTurn).not.toHaveBeenCalled()
      rerender(<MessageList {...props({ blocks, onResendMessage, onRetryTurn, resentMessageIds: new Set(['m1']) })} />)
      expect(screen.queryByRole('button', { name: /^(Retry|Send again)$/ })).toBeNull()
    })

    it('after it was sent again the button is replaced by “Sent again”', () => {
      render(<MessageList {...props({ blocks: view().blocks, onResendMessage: vi.fn(), resentMessageIds: new Set(['m2']) })} />)
      expect(screen.queryByTestId('message-resend')).toBeNull()
      expect(screen.getByTestId('message-resent')).toHaveTextContent('Sent again')
    })

    it('without a resend handler (offline, archived) only the note is shown', () => {
      render(<MessageList {...props({ blocks: view().blocks })} />)
      expect(screen.getByTestId('message-delivery-uncertain')).toHaveTextContent('May not have been delivered')
      expect(screen.queryByTestId('message-resend')).toBeNull()
    })
  })
})

it('folds rewound turns and expands them with no editing actions', async () => {
  const user = userEvent.setup()
  const onRewind = vi.fn()
  const blocks = buildView(evs([
    { type: 'user_message', message_id: 'keep', content: 'kept prompt', by_device: 'me' },
    { type: 'turn_start', turn_id: 1, message_id: 'keep' },
    { type: 'user_message', message_id: 'old', content: 'old prompt', by_device: 'me' },
    { type: 'turn_start', turn_id: 2, message_id: 'old' },
    { type: 'text_delta', text: 'old response' },
    { type: 'rewind', scope: 'files', to_seq: 3, message_id: 'old', message_count: 1 },
    { type: 'rewind', scope: 'conversation', to_seq: 3, message_id: 'old', message_count: 1 },
    { type: 'user_message', message_id: 'new', content: 'new prompt', by_device: 'me' },
    { type: 'turn_start', turn_id: 3, message_id: 'new' },
  ])).blocks
  render(<MessageList {...props({ blocks, onRewind })} />)
  const folded = screen.getByRole('button', { name: 'Rewound 1 message' })
  expect(screen.queryByText('old prompt')).toBeNull()
  await user.click(folded)
  const range = screen.getByTestId('rewound-history')
  expect(within(range).getByText('old prompt')).toBeInTheDocument()
  expect(within(range).getByText('old response')).toBeInTheDocument()
  expect(within(range).getByText(/files restored/i)).toBeInTheDocument()
  expect(within(range).queryByRole('button', { name: 'Rewind to here' })).toBeNull()
  const buttons = screen.getAllByRole('button', { name: 'Rewind to here' })
  expect(buttons).toHaveLength(2)
  await user.click(buttons[1]!)
  expect(onRewind).toHaveBeenCalledWith(expect.objectContaining({ messageId: 'new' }))
})

it('folds queued and merged prompts while leaving the preceding turn tail visible', async () => {
  const user = userEvent.setup()
  const onRestoreRewound = vi.fn()
  const blocks = buildView(evs([
    { type: 'user_message', message_id: 'first', content: 'first prompt', by_device: 'me' },
    { type: 'turn_start', turn_id: 1, message_id: 'first' },
    { type: 'text_delta', text: 'first turn opening' },
    { type: 'user_message', message_id: 'queued', content: 'queued opener', by_device: 'me' },
    { type: 'text_delta', text: 'first turn tail' },
    { type: 'user_message', message_id: 'merged', content: 'merged prompt', by_device: 'me' },
    { type: 'turn_start', turn_id: 2, message_id: 'queued' },
    { type: 'text_delta', text: 'second turn answer' },
    { type: 'rewind', scope: 'conversation', to_seq: 4, turn_seq: 7, message_id: 'queued', message_count: 2 },
  ])).blocks
  render(<MessageList {...props({ blocks, onRestoreRewound })} />)
  expect(screen.getByText('first turn tail')).toBeInTheDocument()
  expect(screen.queryByText('queued opener')).toBeNull()
  expect(screen.queryByText('merged prompt')).toBeNull()
  await user.click(screen.getByRole('button', { name: 'Rewound 2 messages' }))
  const folded = within(screen.getByTestId('rewound-history'))
  expect(folded.getByText('queued opener')).toBeInTheDocument()
  expect(folded.getByText('merged prompt')).toBeInTheDocument()
  expect(folded.getByText('second turn answer')).toBeInTheDocument()
  expect(folded.queryByText('first turn tail')).toBeNull()
  await user.click(folded.getByRole('button', { name: 'Restore files' }))
  expect(onRestoreRewound).toHaveBeenCalledWith('queued')
})

describe('fork from a turn', () => {
  const threeTurns = (): ReturnType<typeof buildView>['blocks'] => buildView(evs([
    { type: 'user_message', message_id: 'm1', content: 'first', by_device: 'me' },
    { type: 'turn_start', turn_id: 1, message_id: 'm1' },
    { type: 'text_delta', text: 'one' },
    { type: 'text_done' },
    { type: 'turn_done', turn_id: 1, reason: 'completed' },
    { type: 'user_message', message_id: 'm2', content: 'second', by_device: 'me' },
    { type: 'turn_start', turn_id: 2, message_id: 'm2' },
    { type: 'text_delta', text: 'two' },
    { type: 'text_done' },
    { type: 'turn_done', turn_id: 2, reason: 'completed' },
    { type: 'user_message', message_id: 'm3', content: 'third', by_device: 'me' },
    { type: 'turn_start', turn_id: 3, message_id: 'm3' },
    { type: 'text_delta', text: 'three' },
    { type: 'text_done' },
    { type: 'turn_done', turn_id: 3, reason: 'completed' },
  ])).blocks

  it('puts “Fork from here” next to each turn’s copy button: earlier turns fork at their turn, the last one at the end of the session', async () => {
    const user = userEvent.setup()
    const onFork = vi.fn()
    render(<MessageList {...props({ blocks: threeTurns(), onFork, forkAtTurn: true })} />)
    const forks = screen.getAllByTestId('turn-fork')
    expect(forks).toHaveLength(3)
    expect(forks[0]).toHaveAccessibleName('Fork from here')
    // 和复制按钮挨着
    expect(forks[0]!.parentElement).toContainElement(screen.getAllByTestId('turn-copy')[0]!)
    await user.click(forks[0]!)
    expect(onFork).toHaveBeenLastCalledWith(1)
    await user.click(forks[2]!)
    expect(onFork).toHaveBeenLastCalledWith(undefined)
  })

  it('without node support for earlier turns only the last turn can be forked', () => {
    render(<MessageList {...props({ blocks: threeTurns(), onFork: () => {}, forkAtTurn: false })} />)
    expect(screen.getAllByTestId('turn-fork')).toHaveLength(1)
    expect(screen.getAllByTestId('turn-done').at(-1)).toContainElement(screen.getByTestId('turn-fork'))
  })

  it('a disabled fork button stays focusable, explains why on hover, and a tap says why instead of forking', async () => {
    const user = userEvent.setup()
    const onFork = vi.fn()
    useUi.setState({ toasts: [] })
    render(<MessageList {...props({ blocks: threeTurns(), onFork, forkAtTurn: true, forkDisabledReason: 'Wait for the session.' })} />)
    const fork = screen.getAllByTestId('turn-fork')[0]!
    expect(fork).toHaveAttribute('aria-disabled', 'true')
    expect(fork).toHaveAccessibleDescription('Wait for the session.')
    await user.click(fork)
    expect(onFork).not.toHaveBeenCalled()
    expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['Wait for the session.'])
  })

  it('has no fork button without onFork', () => {
    render(<MessageList {...props({ blocks: threeTurns() })} />)
    expect(screen.queryByTestId('turn-fork')).toBeNull()
  })

  it('has no fork button inside rewound turns; the turn before them becomes the last one', async () => {
    const user = userEvent.setup()
    const blocks = buildView(evs([
      { type: 'user_message', message_id: 'keep', content: 'kept prompt', by_device: 'me' },
      { type: 'turn_start', turn_id: 1, message_id: 'keep' },
      { type: 'text_delta', text: 'kept' },
      { type: 'text_done' },
      { type: 'turn_done', turn_id: 1, reason: 'completed' },
      { type: 'user_message', message_id: 'old', content: 'old prompt', by_device: 'me' },
      { type: 'turn_start', turn_id: 2, message_id: 'old' },
      { type: 'text_delta', text: 'old response' },
      { type: 'text_done' },
      { type: 'turn_done', turn_id: 2, reason: 'completed' },
      { type: 'rewind', scope: 'conversation', to_seq: 6, turn_seq: 7, message_id: 'old', message_count: 1 },
    ])).blocks
    const onFork = vi.fn()
    render(<MessageList {...props({ blocks, onFork, forkAtTurn: true })} />)
    await user.click(screen.getByRole('button', { name: 'Rewound 1 message' }))
    expect(within(screen.getByTestId('rewound-history')).queryByTestId('turn-fork')).toBeNull()
    // 剩下的第一轮成了最后一轮：从会话末尾分叉
    const forks = screen.getAllByTestId('turn-fork')
    expect(forks).toHaveLength(1)
    await user.click(forks[0]!)
    expect(onFork).toHaveBeenCalledWith(undefined)
  })
})

describe('rewind to a message', () => {
  const twoTurns = (): ReturnType<typeof buildView>['blocks'] => buildView(evs([
    { type: 'user_message', message_id: 'm1', content: 'first', by_device: 'me' },
    { type: 'turn_start', turn_id: 1, message_id: 'm1' },
    { type: 'turn_done', turn_id: 1, reason: 'completed' },
    { type: 'user_message', message_id: 'm2', content: 'second', by_device: 'me' },
    { type: 'turn_start', turn_id: 2, message_id: 'm2' },
    { type: 'turn_done', turn_id: 2, reason: 'completed' },
  ])).blocks

  it('is an icon under each message that opened a turn, with no visible text', async () => {
    const user = userEvent.setup()
    const onRewind = vi.fn()
    render(<MessageList {...props({ blocks: twoTurns(), onRewind })} />)
    const icons = screen.getAllByRole('button', { name: 'Rewind to here' })
    expect(icons).toHaveLength(2)
    expect(icons[0]).toHaveAttribute('data-testid', 'message-rewind')
    expect(icons[0]).toHaveTextContent('')
    expect(within(screen.getAllByTestId('message-user')[1]!).getByTestId('message-rewind')).toBe(icons[1])
    await user.click(icons[1]!)
    expect(onRewind).toHaveBeenCalledWith(expect.objectContaining({ messageId: 'm2' }))
  })

  it('while the session is busy the icon explains why and a tap says it instead of rewinding', async () => {
    const user = userEvent.setup()
    const onRewind = vi.fn()
    useUi.setState({ toasts: [] })
    render(<MessageList {...props({ blocks: twoTurns(), onRewind, rewindDisabledReason: 'Wait until the session is idle.' })} />)
    const icon = screen.getAllByTestId('message-rewind')[0]!
    expect(icon).toHaveAttribute('aria-disabled', 'true')
    expect(icon).toHaveAccessibleDescription('Wait until the session is idle.')
    // 原因不再在每条消息下面写一遍
    expect(screen.queryByText('Wait until the session is idle.')).toBeNull()
    await user.click(icon)
    expect(onRewind).not.toHaveBeenCalled()
    expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['Wait until the session is idle.'])
  })
})

describe('workspace tool events', () => {
  it('renders read, write, edit, find, search and shell events through the usual cards', async () => {
    const calls: Array<Extract<Event, { type: 'tool_call' }>> = [
      { type: 'tool_call', id: 'read', name: 'Read', title: 'Read input.txt', category: 'file_read', input: { file_path: 'input.txt' }, detail: { path: 'input.txt' } },
      { type: 'tool_call', id: 'write', name: 'Write', title: 'Write new.txt', category: 'file_edit', input: { file_path: 'new.txt', content: 'Written text' }, detail: { path: 'new.txt', edit_kind: 'write' } },
      { type: 'tool_call', id: 'edit', name: 'Edit', title: 'Edit old.txt', category: 'file_edit', input: { file_path: 'old.txt', old_string: 'Before edit', new_string: 'After edit' }, detail: { path: 'old.txt', edit_kind: 'edit' } },
      { type: 'tool_call', id: 'glob', name: 'Glob', title: 'Find *.txt', category: 'search', input: { pattern: '*.txt' }, detail: { query: '*.txt', path: 'docs' } },
      { type: 'tool_call', id: 'grep', name: 'Grep', title: 'Search for TODO', category: 'search', input: { pattern: 'TODO' }, detail: { query: 'TODO', path: 'src' } },
      { type: 'tool_call', id: 'shell', name: 'Shell', title: 'Run pwd', category: 'shell', input: { command: 'pwd' }, detail: { command: 'pwd' } },
    ]
    const outputs = ['Read text', 'File written', 'File edited', 'docs/guide.txt', 'src/app.ts:TODO', '/workspace']
    const results: Partial<Record<string, ToolResultDetail>> = {
      write: { unified_diff: '--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+Written text\n' },
      edit: { unified_diff: '--- a/old.txt\n+++ b/old.txt\n@@ -1 +1 @@\n-Before edit\n+After edit\n' },
      glob: { match_count: 1 },
      grep: { match_count: 1 },
      shell: { exit_code: 0 },
    }
    const events = calls.flatMap((call, index): Event[] => [
      call,
      { type: 'tool_result', id: call.id, output: outputs[index], detail: results[call.id], is_error: false },
    ])
    render(<MessageList {...props({ blocks: buildView(evs(events)).blocks })} />)
    // 6 步连在一起，先展开收起的那一段
    await userEvent.click(within(screen.getByTestId('step-group')).getByRole('button', { expanded: false }))
    const cards = screen.getAllByTestId('tool-block')
    expect(cards.map((card) => card.dataset.category)).toEqual(['file_read', 'file_edit', 'file_edit', 'search', 'search', 'shell'])
    const labels = ['Read input.txt', 'Edit new.txt', 'Edit old.txt', 'Search “*.txt” 1 result docs', 'Search “TODO” 1 result src', 'pwd']
    for (const [index, card] of cards.entries()) {
      expect(card).toHaveTextContent(labels[index]!)
      await userEvent.click(within(card).getByRole('button', { expanded: false }))
    }
    expect(await within(cards[1]!).findByTestId('diff-file')).toHaveTextContent('Written text')
    expect(await within(cards[2]!).findByTestId('diff-file')).toHaveTextContent('After edit')
    expect(cards[3]).toHaveTextContent('docs')
    expect(cards[4]).toHaveTextContent('src')
    expect(within(cards[5]!).getByTestId('tool-command')).toHaveTextContent('$ pwd')
    for (const index of [0, 3, 4, 5]) expect(within(cards[index]!).getByTestId('tool-output')).toHaveTextContent(outputs[index]!)
  })
})

describe('consecutive steps', () => {
  const read = (id: string, path: string): Event[] => [
    { type: 'tool_call', id, name: 'Read', title: `Read ${path}`, category: 'file_read', input: { file_path: path }, detail: { path } },
    { type: 'tool_result', id, output: 'text', is_error: false },
  ]
  const grep = (id: string): Event[] => [
    { type: 'tool_call', id, name: 'Grep', title: 'Search', category: 'search', input: { pattern: 'x' }, detail: { query: 'x' } },
    { type: 'tool_result', id, output: 'a.ts', is_error: false, detail: { match_count: 1 } },
  ]
  const shell = (id: string, result: 'ok' | 'fail' | 'running' = 'ok'): Event[] => [
    { type: 'tool_call', id, name: 'Bash', title: id, category: 'shell', input: { command: id }, detail: { command: id } },
    ...(result === 'running' ? [] : [{ type: 'tool_result', id, output: '', is_error: result === 'fail', detail: { exit_code: result === 'fail' ? 1 : 0 } } as Event]),
  ]
  const start: Event = { type: 'turn_start', turn_id: 1, message_id: 'm1' }
  const done: Event = { type: 'turn_done', turn_id: 1, reason: 'completed' }

  beforeEach(() => usePrefs.setState({ toolSteps: 'grouped', thinkingDisplay: 'collapsed' }))

  it('an earlier batch that only extends the first collapsed group counts as nothing new', async () => {
    const events = evs([start, ...grep('a'), ...grep('b'), ...grep('c'), ...grep('d'), ...grep('e'), done])
    const show = (offset: number) => (
      <MessageList {...props({ blocks: buildView(events.slice(offset)).blocks, oldestSeq: events[offset]!.seq, hasMoreOlder: true })} />
    )
    const { rerender } = render(show(3))
    await userEvent.setup().click(screen.getByTestId('load-older'))
    rerender(show(1))
    expect(screen.getByTestId('step-group')).toHaveTextContent('5 steps')
    expect(useUi.getState().toasts.at(-1)?.text).toMatch(/merged into existing messages/)
  })

  it('a finished turn folds 4 or more consecutive steps into one summary row that reads as a sentence; 3 or fewer stay as rows', async () => {
    const view = buildView(evs([start, ...read('r1', 'a.ts'), ...grep('g1'), ...read('r2', 'b.ts'), ...shell('false', 'fail'), ...read('r3', 'c.ts'), { type: 'text_delta', text: 'done' }, ...shell('ls'), ...shell('pwd'), done]))
    render(<MessageList {...props({ blocks: view.blocks })} />)
    const group = screen.getByTestId('step-group')
    const button = within(group).getByRole('button', { expanded: false })
    expect(button).toHaveAccessibleName('5 steps: Read 3, Search 1, Run 1, 1 failed')
    expect(button).toHaveTextContent('5 steps · Read 3 · Search 1 · Run 1 · 1 failed')
    expect(within(group).getByTestId('step-group-failed')).toHaveClass('text-danger')
    // 文字之后的两步不够 4 步，照常是两行
    expect(screen.getAllByTestId('tool-block')).toHaveLength(2)
    await userEvent.click(button)
    expect(within(group).getAllByTestId('tool-block')).toHaveLength(5)
    expect(within(group).getByTestId('step-group-rows')).toHaveClass('border-l-2')
  })

  it('while the turn runs, the current run shows its latest 3 steps and folds the earlier ones; it becomes a summary when the turn ends', async () => {
    const events = [start, ...read('r1', 'a.ts'), ...read('r2', 'b.ts'), ...read('r3', 'c.ts'), ...grep('g1'), ...read('r4', 'd.ts'), ...shell('make', 'running')]
    const { rerender } = render(<MessageList {...props({ blocks: buildView(evs(events)).blocks, running: true })} />)
    const group = screen.getByTestId('step-group')
    expect(group).toHaveAttribute('data-live', 'true')
    const earlier = within(group).getByRole('button', { name: '3 earlier steps' })
    expect(screen.getAllByTestId('tool-block').map((b) => b.dataset.category)).toEqual(['search', 'file_read', 'shell'])
    await userEvent.click(earlier)
    expect(screen.getAllByTestId('tool-block')).toHaveLength(6)
    await userEvent.click(earlier)
    resetSeq()
    rerender(<MessageList {...props({ blocks: buildView(evs([...events, ...shell('make2'), done])).blocks, running: false })} />)
    expect(screen.queryAllByTestId('tool-block')).toHaveLength(0)
    expect(within(screen.getByTestId('step-group')).getByRole('button', { expanded: false })).toHaveAccessibleName(/^7 steps: Read 4, Run 2, Search 1$/)
  })

  it('never folds a running or failed step of the live run', () => {
    const events = [start, ...shell('one', 'fail'), ...read('r1', 'a.ts'), ...read('r2', 'b.ts'), ...read('r3', 'c.ts'), ...read('r4', 'd.ts'), ...read('r5', 'e.ts')]
    render(<MessageList {...props({ blocks: buildView(evs(events)).blocks, running: true })} />)
    expect(screen.getByRole('button', { name: '2 earlier steps' })).toBeInTheDocument()
    const shown = screen.getAllByTestId('tool-block')
    expect(shown.map((b) => b.dataset.state)).toEqual(['error', 'done', 'done', 'done'])
  })

  it('“Show all” in the appearance settings groups nothing', () => {
    usePrefs.setState({ toolSteps: 'all' })
    render(<MessageList {...props({ blocks: buildView(evs([start, ...read('r1', 'a'), ...read('r2', 'b'), ...read('r3', 'c'), ...read('r4', 'd'), ...read('r5', 'e'), done])).blocks })} />)
    expect(screen.queryByTestId('step-group')).toBeNull()
    expect(screen.getAllByTestId('tool-block')).toHaveLength(5)
  })

  it('a subagent is one step (its inner calls do not count); hidden thinking is not a step', () => {
    usePrefs.setState({ thinkingDisplay: 'hidden' })
    const events: Event[] = [
      start,
      { type: 'thinking_delta', text: 'hmm' },
      { type: 'thinking_done', duration_ms: 2000 },
      { type: 'tool_call', id: 'a1', name: 'Task', title: 'Explore', category: 'subagent', input: {} },
      ...read('r1', 'a.ts').map((e) => (e.type === 'tool_call' ? { ...e, parent_id: 'a1' } : e)),
      ...read('r2', 'b.ts').map((e) => (e.type === 'tool_call' ? { ...e, parent_id: 'a1' } : e)),
      { type: 'tool_result', id: 'a1', output: 'found it', is_error: false },
      ...read('r3', 'c.ts'),
      ...grep('g1'),
      ...shell('ls'),
      done,
    ]
    render(<MessageList {...props({ blocks: buildView(evs(events)).blocks })} />)
    expect(within(screen.getByTestId('step-group')).getByRole('button', { expanded: false })).toHaveAccessibleName('4 steps: Subagent 1, Read 1, Search 1, Run 1')
  })

  it('a search hit inside a folded run opens it', () => {
    const events = evs([start, ...read('r1', 'a.ts'), ...read('r2', 'b.ts'), ...read('r3', 'c.ts'), ...read('r4', 'd.ts'), done])
    const hit = events.find((e) => e.event.type === 'tool_call' && e.event.id === 'r3')!.seq
    render(<MessageList {...props({ blocks: buildView(events).blocks, focusSeq: hit, onFocused: () => {} })} />)
    expect(screen.getByTestId('step-group')).toHaveAttribute('data-state', 'open')
    expect(screen.getAllByTestId('tool-block')).toHaveLength(4)
  })

  it('keeps a run open while virtualization unmounts and remounts it', async () => {
    const height = vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
      return this instanceof HTMLElement && this.dataset.testid === 'message-list' ? 600 : 0
    })
    const width = vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(function (this: Element) {
      return this instanceof HTMLElement && this.dataset.testid === 'message-list' ? 800 : 0
    })
    const rowHeight = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.dataset.index !== undefined ? 50 : 0
    })
    try {
      const users = Array.from({ length: VIRTUALIZE_THRESHOLD + 5 }, (_, i): Event => ({ type: 'user_message', message_id: `m${i}`, content: `msg ${i}`, by_device: 'me' }))
      const blocks = buildView(evs([start, ...read('r1', 'a'), ...read('r2', 'b'), ...read('r3', 'c'), ...read('r4', 'd'), done, ...users])).blocks
      render(<MessageList {...props({ blocks })} />)
      const list = screen.getByTestId('message-list')
      // 从底部滚回顶部：第一段在视口里
      list.scrollTop = 0
      list.dispatchEvent(new Event('scroll'))
      const group = await screen.findByTestId('step-group')
      await userEvent.click(within(group).getByRole('button', { expanded: false }))
      // 滚到底：那一段被卸掉
      list.scrollTop = 5000
      list.dispatchEvent(new Event('scroll'))
      await vi.waitFor(() => expect(screen.queryByTestId('step-group')).toBeNull())
      list.scrollTop = 0
      list.dispatchEvent(new Event('scroll'))
      expect(await screen.findByTestId('step-group')).toHaveAttribute('data-state', 'open')
    } finally {
      height.mockRestore()
      width.mockRestore()
      rowHeight.mockRestore()
    }
  })
})
