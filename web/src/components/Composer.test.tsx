import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useDrafts } from '@/stores/drafts'
import { usePrefs } from '@/stores/prefs'
import { resolveDefaults } from '@/features/settings/resolve'
import { mockAgent } from '@/test/factories'
import { Composer, type ComposerOptionsControl } from './Composer'
import { SettingsControls } from './SettingsControls'

beforeEach(() => {
  useDrafts.setState({ byKey: {}, loaded: {}, inflight: {} })
  usePrefs.setState({ enterBehavior: 'send' })
})

describe('Composer', () => {
  it('sends on Enter, keeps Shift+Enter as a newline, and clears the draft', async () => {
    const onSend = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={onSend} />)
    const input = screen.getByTestId('composer-input')
    await user.type(input, 'hello{Shift>}{Enter}{/Shift}world')
    expect(input).toHaveValue('hello\nworld')
    await user.keyboard('{Enter}')
    expect(onSend).toHaveBeenCalledWith('hello\nworld', [])
    expect(input).toHaveValue('')
  })

  it('does not send empty or blocked messages', async () => {
    const onSend = vi.fn()
    const user = userEvent.setup()
    const { rerender } = render(<Composer draftKey="s1" onSend={onSend} />)
    expect(screen.getByTestId('composer-send')).toBeDisabled()
    await user.type(screen.getByTestId('composer-input'), 'x')
    expect(screen.getByTestId('composer-send')).toBeEnabled()
    rerender(<Composer draftKey="s1" onSend={onSend} blockedReason="Node is offline" />)
    expect(screen.getByTestId('composer-send')).toBeDisabled()
    expect(screen.getByTestId('composer-blocked')).toHaveTextContent('Node is offline')
    // 阻塞时输入框仍然可用
    expect(screen.getByTestId('composer-input')).toBeEnabled()
  })

  it('the send and stop buttons are round: the caller\'s rounded-full replaces the base rounded-md', () => {
    const { rerender } = render(<Composer draftKey="s1" onSend={() => {}} />)
    const send = screen.getByTestId('composer-send')
    expect(send).toHaveClass('rounded-full')
    expect(send).not.toHaveClass('rounded-md')
    rerender(<Composer draftKey="s1" onSend={() => {}} onStop={() => {}} running />)
    const stop = screen.getByTestId('composer-stop')
    expect(stop).toHaveClass('rounded-full')
    expect(stop).not.toHaveClass('rounded-md')
  })

  it('in newline mode Enter inserts a line break and Ctrl+Enter sends', async () => {
    usePrefs.setState({ enterBehavior: 'newline' })
    const onSend = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={onSend} />)
    const input = screen.getByTestId('composer-input')
    await user.type(input, 'a{Enter}b')
    expect(onSend).not.toHaveBeenCalled()
    await user.keyboard('{Control>}{Enter}{/Control}')
    expect(onSend).toHaveBeenCalledWith('a\nb', [])
  })

  it('shows Stop while running and labels typed text as queued for the next turn', async () => {
    const onStop = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={onStop} running queueNotice />)
    await user.click(screen.getByTestId('composer-stop'))
    expect(onStop).toHaveBeenCalled()
    expect(screen.queryByTestId('composer-queue-notice')).toBeNull()
    await user.type(screen.getByTestId('composer-input'), 'follow-up')
    expect(screen.getByTestId('composer-queue-notice')).toHaveTextContent(/after this turn/i)
  })

  it('puts the queued notice on the left of the same row as the aside (branch chip) on the right', async () => {
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={() => {}} running queueNotice aside={<span data-testid="chip">branch</span>} />)
    await user.type(screen.getByTestId('composer-input'), 'follow-up')
    const notice = screen.getByTestId('composer-queue-notice')
    const aside = screen.getByTestId('composer-aside')
    expect(notice.parentElement).toBe(aside.parentElement)
    expect(notice.compareDocumentPosition(aside) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  it('Esc while running arms the Stop button, a second Esc stops', async () => {
    const onStop = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={onStop} running />)
    await user.click(screen.getByTestId('composer-input'))
    await user.keyboard('{Escape}')
    expect(screen.getByTestId('composer-stop')).toHaveAttribute('data-armed', 'true')
    expect(screen.getByTestId('composer-stop')).toHaveFocus()
    expect(onStop).not.toHaveBeenCalled()
    await user.keyboard('{Escape}')
    expect(onStop).toHaveBeenCalledTimes(1)
  })

  it('a held-down Esc (auto-repeat) arms the Stop button but never confirms it', async () => {
    const onStop = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={onStop} running />)
    await user.click(screen.getByTestId('composer-input'))
    // 第一下装填；后面的 repeat 事件不算
    fireEvent.keyDown(screen.getByTestId('composer-input'), { key: 'Escape' })
    expect(screen.getByTestId('composer-stop')).toHaveAttribute('data-armed', 'true')
    for (let i = 0; i < 5; i++) fireEvent.keyDown(screen.getByTestId('composer-stop'), { key: 'Escape', repeat: true })
    fireEvent.keyDown(screen.getByTestId('composer-input'), { key: 'Escape', repeat: true })
    expect(onStop).not.toHaveBeenCalled()
    // 松开再按一次才算确认
    fireEvent.keyDown(screen.getByTestId('composer-stop'), { key: 'Escape' })
    expect(onStop).toHaveBeenCalledTimes(1)
  })

  it('a held-down Enter sends once, not once per repeat', async () => {
    const onSend = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={onSend} />)
    const input = screen.getByTestId('composer-input')
    await user.type(input, 'hello')
    fireEvent.keyDown(input, { key: 'Enter', repeat: true })
    expect(onSend).not.toHaveBeenCalled()
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(onSend).toHaveBeenCalledTimes(1)
  })

  it('an Enter that confirms an input-method candidate does not send (isComposing, or keyCode 229 as Safari reports it)', async () => {
    const onSend = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={onSend} />)
    const input = screen.getByTestId('composer-input')
    await user.type(input, 'にほんご')
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true })
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 })
    expect(onSend).not.toHaveBeenCalled()
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 13 })
    expect(onSend).toHaveBeenCalledWith('にほんご', [])
  })

  it('an Esc that cancels an input-method composition neither arms nor confirms Stop', async () => {
    const onStop = vi.fn()
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={onStop} running />)
    const input = screen.getByTestId('composer-input')
    await user.click(input)
    // 输入法里连按两下 Esc（取消选词、再取消组合）
    fireEvent.keyDown(input, { key: 'Escape', isComposing: true })
    fireEvent.keyDown(input, { key: 'Escape', keyCode: 229 })
    expect(screen.getByTestId('composer-stop')).toHaveAttribute('data-armed', 'false')
    expect(input).toHaveFocus()
    expect(onStop).not.toHaveBeenCalled()
  })

  it('draws a solid focus ring on the whole box, keeps a forced-colors outline on the textarea, and is at least 16px on touch screens', () => {
    render(<Composer draftKey="s1" onSend={() => {}} onStop={() => {}} running />)
    const box = screen.getByTestId('composer-box')
    expect(box.className).toContain('focus-within:ring-accent')
    expect(box.className).not.toMatch(/ring-accent\//)
    const input = screen.getByTestId('composer-input')
    expect(input.className).toContain('focus:outline-hidden')
    expect(input.className).not.toContain('outline-none')
    expect(input.className).toContain('[@media(pointer:coarse)]:text-[max(0.9375rem,16px)]')
    // 危险色底上的停止图标用 danger-fg（Button 的 danger 样式自带，深色下白字对浅红底不到 3:1）
    const stop = screen.getByTestId('composer-stop').className
    expect(stop).toContain('text-danger-fg')
    expect(stop).not.toContain('text-white')
  })

  it('marks the armed Stop with an outline (kept in forced-colors mode), not only a box-shadow ring', async () => {
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={() => {}} onStop={() => {}} running />)
    await user.click(screen.getByTestId('composer-input'))
    await user.keyboard('{Escape}')
    const stop = screen.getByTestId('composer-stop')
    expect(stop.className).toContain('outline-danger')
    expect(stop.className).toContain('forced-colors:outline-double')
  })

  it('grows with its content: by script where field-sizing is not supported, by CSS (no inline height) where it is', async () => {
    const user = userEvent.setup()
    try {
      vi.stubGlobal('CSS', { supports: () => false })
      const first = render(<Composer draftKey="s1" onSend={() => {}} />)
      await user.type(screen.getByTestId('composer-input'), 'x')
      expect(screen.getByTestId('composer-input').style.height).not.toBe('')
      first.unmount()
      vi.stubGlobal('CSS', { supports: (p: string, v: string) => p === 'field-sizing' && v === 'content' })
      render(<Composer draftKey="s2" onSend={() => {}} />)
      const input = screen.getByTestId('composer-input')
      await user.type(input, 'y')
      expect(input.style.height).toBe('')
      expect(input.className).toContain('supports-[field-sizing:content]:not-placeholder-shown:field-sizing-content')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('does not offer Stop when idle', () => {
    render(<Composer draftKey="s1" onSend={() => {}} onStop={() => {}} />)
    expect(screen.queryByTestId('composer-stop')).toBeNull()
  })

  it('persists the draft per key and restores it', async () => {
    const user = userEvent.setup()
    const { unmount } = render(<Composer draftKey="s1" onSend={() => {}} />)
    await user.type(screen.getByTestId('composer-input'), 'draft text')
    unmount()
    render(<Composer draftKey="s1" onSend={() => {}} />)
    expect(screen.getByTestId('composer-input')).toHaveValue('draft text')
    render(<Composer draftKey="s2" onSend={() => {}} />)
    expect(screen.getAllByTestId('composer-input')[1]).toHaveValue('')
  })

  it('renders the options bar inline on wide screens', () => {
    render(<Composer draftKey="s1" onSend={() => {}} options={(layout) => <div data-testid="opts">{layout}</div>} />)
    expect(screen.getByTestId('opts')).toHaveTextContent('inline')
  })
})

describe('Composer options control', () => {
  const opts = (_layout: 'inline' | 'stacked', ctl: ComposerOptionsControl) => (
    <button type="button" data-testid="ins" onClick={() => ctl.insertCommand('compact', ['compact', 'usage'])}>
      ins
    </button>
  )
  it('insertCommand writes /name into an empty draft and focuses the input with the caret at the end', async () => {
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={vi.fn()} options={opts} />)
    await user.click(screen.getByTestId('ins'))
    const input = screen.getByTestId('composer-input') as HTMLTextAreaElement
    expect(input).toHaveValue('/compact ')
    await waitFor(() => expect(input).toHaveFocus())
    expect(input.selectionStart).toBe(input.value.length)
  })
  it('insertCommand replaces a leading command in a non-empty draft', async () => {
    const user = userEvent.setup()
    render(<Composer draftKey="s1" onSend={vi.fn()} options={opts} />)
    await user.type(screen.getByTestId('composer-input'), '/usage fix the bug')
    await user.click(screen.getByTestId('ins'))
    expect(screen.getByTestId('composer-input')).toHaveValue('/compact fix the bug')
  })
  it('picking a command in the real popover leaves the focus in the input, not on the popover trigger', async () => {
    const user = userEvent.setup()
    const agent = mockAgent({ commands: [{ name: 'goal' }, { name: 'compact' }] })
    render(
      <Composer
        draftKey="s1"
        onSend={vi.fn()}
        options={(layout, ctl) => <SettingsControls agent={agent} value={resolveDefaults(agent, [])} onChange={() => {}} customKey="n:mock" idPrefix="option" layout={layout} onInsertCommand={ctl.insertCommand} />}
      />,
    )
    await user.click(screen.getByTestId('option-commands'))
    await user.click(await screen.findByTestId('option-command-goal'))
    // 等弹层关闭时 Radix 的焦点归还（也是延后一个 task）跑完，再看焦点停在哪
    await new Promise((r) => setTimeout(r, 80))
    const input = screen.getByTestId('composer-input')
    expect(input).toHaveValue('/goal ')
    expect(input).toHaveFocus()
  })

  describe('collapsible (phone, ADR-81)', () => {
    const fab = () => screen.queryByTestId('composer-fab')

    it('starts as the floating button when the draft is empty and expands with the input focused', async () => {
      const user = userEvent.setup()
      render(<Composer draftKey="s1" onSend={vi.fn()} collapsible autoFocus />)
      expect(screen.getByTestId('composer')).toHaveAttribute('data-collapsed', 'true')
      // 可收起时不理 autoFocus：进入会话页不弹键盘
      expect(screen.getByTestId('composer-input')).not.toHaveFocus()
      await user.click(fab()!)
      expect(fab()).toBeNull()
      expect(screen.getByTestId('composer')).toHaveAttribute('data-collapsed', 'false')
      expect(screen.getByTestId('composer-input')).toHaveFocus()
    })

    it('collapses after sending', async () => {
      const onSend = vi.fn()
      const user = userEvent.setup()
      render(<Composer draftKey="s1" onSend={onSend} collapsible />)
      await user.click(fab()!)
      await user.type(screen.getByTestId('composer-input'), 'hi')
      await user.click(screen.getByTestId('composer-send'))
      expect(onSend).toHaveBeenCalledWith('hi', [])
      expect(screen.getByTestId('composer-input')).not.toHaveFocus()
      expect(await screen.findByTestId('composer-fab')).toBeInTheDocument()
    })

    it('collapses on a tap outside only while the draft is empty', async () => {
      const user = userEvent.setup()
      render(
        <>
          <p data-testid="outside">messages</p>
          <Composer draftKey="s1" onSend={vi.fn()} collapsible />
        </>,
      )
      await user.click(fab()!)
      await user.type(screen.getByTestId('composer-input'), 'half written')
      await user.click(screen.getByTestId('outside'))
      await new Promise((r) => setTimeout(r, 500))
      expect(fab()).toBeNull()
      await user.clear(screen.getByTestId('composer-input'))
      await user.click(screen.getByTestId('outside'))
      expect(await screen.findByTestId('composer-fab')).toBeInTheDocument()
    })

    it('opens without focusing when the draft already has text', () => {
      useDrafts.getState().setText('s1', 'draft')
      render(<Composer draftKey="s1" onSend={vi.fn()} collapsible />)
      expect(fab()).toBeNull()
      expect(screen.getByTestId('composer-input')).not.toHaveFocus()
    })

    it('expands and focuses when focusToken changes', async () => {
      const { rerender } = render(<Composer draftKey="s1" onSend={vi.fn()} collapsible focusToken={0} />)
      expect(fab()).toBeInTheDocument()
      rerender(<Composer draftKey="s1" onSend={vi.fn()} collapsible focusToken={1} />)
      await waitFor(() => expect(screen.getByTestId('composer-input')).toHaveFocus())
      expect(fab()).toBeNull()
    })

    it('shows the row above the input next to the floating button', () => {
      render(<Composer draftKey="s1" onSend={vi.fn()} collapsible above={<span data-testid="chip">2 tasks</span>} />)
      expect(screen.getByTestId('chip')).toBeInTheDocument()
      expect(fab()).toBeInTheDocument()
    })

    it('reports the collapsed state', async () => {
      const onCollapsedChange = vi.fn()
      const user = userEvent.setup()
      render(<Composer draftKey="s1" onSend={vi.fn()} collapsible onCollapsedChange={onCollapsedChange} />)
      expect(onCollapsedChange).toHaveBeenLastCalledWith(true)
      await user.click(fab()!)
      expect(onCollapsedChange).toHaveBeenLastCalledWith(false)
    })

    it('is never collapsed without the prop', () => {
      render(<Composer draftKey="s1" onSend={vi.fn()} />)
      expect(fab()).toBeNull()
      expect(screen.getByTestId('composer')).not.toHaveAttribute('data-collapsed')
    })
  })
})
