import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Loader2 } from 'lucide-react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { copyText } from '@/lib/clipboard'
import { useUi } from '@/stores/ui'
import { Chip, CopyButton, Segmented, Switch, Tabs } from './Misc'

vi.mock('@/lib/clipboard', () => ({ copyText: vi.fn() }))
const copy = vi.mocked(copyText)

beforeEach(() => {
  copy.mockReset()
  useUi.setState({ toasts: [] })
})
afterEach(() => vi.useRealTimers())

describe('CopyButton', () => {
  it('announces "Copied" in a status region next to the button; the visible text is the name', async () => {
    copy.mockResolvedValue()
    const user = userEvent.setup()
    render(<CopyButton text="abc" />)
    const button = screen.getByRole('button', { name: 'Copy' })
    expect(button).not.toHaveAttribute('aria-label')
    // 状态区一开始就在（空的），不在按钮里面：按钮的子元素对读屏是展示性的
    const status = screen.getByRole('status')
    expect(status).toBeEmptyDOMElement()
    expect(button).not.toContainElement(status)
    await user.click(button)
    expect(copy).toHaveBeenCalledWith('abc')
    expect(status).toHaveTextContent('Copied')
    expect(screen.getByRole('button', { name: 'Copied' })).toHaveAttribute('data-copied', 'true')
  })

  it('icon-only: aria-label names it; a repeat copy still changes the status text so it is announced again', async () => {
    copy.mockResolvedValue()
    const user = userEvent.setup()
    render(<CopyButton text="id-1" iconOnly label="Copy account id" />)
    const button = screen.getByRole('button', { name: 'Copy account id' })
    await user.click(button)
    const status = screen.getByRole('status')
    const first = status.textContent
    expect(first).toBe('Copied')
    await user.click(button)
    expect(status.textContent).not.toBe(first)
    expect(status.textContent?.trim()).toBe('Copied')
  })

  it('a failure is shown on the button and announced, without a toast (a toast is hidden from screen readers while a modal is open)', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    copy.mockRejectedValue(new Error('denied'))
    const user = userEvent.setup()
    render(<CopyButton text="x" iconOnly label="Copy path" />)
    await user.click(screen.getByRole('button', { name: 'Copy path' }))
    // 只有图标的按钮失败时也显示文字，这时文字就是名称
    const button = screen.getByRole('button', { name: 'Copy failed' })
    expect(button).toHaveAttribute('data-failed', 'true')
    expect(button).toHaveTextContent('Copy failed')
    expect(screen.getByRole('status')).toHaveTextContent('Copy failed')
    expect(useUi.getState().toasts).toHaveLength(0)
  })

  it('goes back to idle after a while and clears the status text', async () => {
    vi.useFakeTimers()
    copy.mockResolvedValue()
    render(<CopyButton text="abc" />)
    await act(async () => {
      screen.getByRole('button', { name: 'Copy' }).click()
    })
    expect(screen.getByRole('status')).toHaveTextContent('Copied')
    act(() => vi.advanceTimersByTime(1600))
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument()
    expect(screen.getByRole('status')).toBeEmptyDOMElement()
  })
})

describe('Chip', () => {
  it('dotOnMobile without an icon shows a dot (hidden from sm up) and keeps the text for screen readers', () => {
    render(
      <Chip tone="danger" dotOnMobile testId="chip">
        Error
      </Chip>,
    )
    const chip = screen.getByTestId('chip')
    expect(chip.querySelector('.rounded-full.size-2')).not.toBeNull()
    expect(chip).toHaveTextContent('Error')
  })

  it('dotOnMobile with an icon shows the icon instead of the color-only dot', () => {
    render(
      <Chip tone="danger" dotOnMobile testId="chip" icon={<Loader2 data-testid="chip-icon" className="size-3" />}>
        Error
      </Chip>,
    )
    const chip = screen.getByTestId('chip')
    expect(chip.querySelector('.rounded-full.size-2')).toBeNull()
    expect(screen.getByTestId('chip-icon')).toBeInTheDocument()
  })
})

describe('Segmented', () => {
  it('marks the selected item as a raised tile without an accent ring, and keeps the focus ring inside the scrolling track', () => {
    render(
      <Segmented
        value="b"
        onChange={() => {}}
        ariaLabel="Theme"
        options={[
          { value: 'a', label: 'A' },
          { value: 'b', label: 'B' },
        ]}
      />,
    )
    const on = screen.getByRole('radio', { name: 'B' })
    expect(on).toHaveAttribute('data-state', 'on')
    expect(on.className).toMatch(/data-\[state=on\]:bg-surface/)
    expect(on.className).toMatch(/data-\[state=on\]:text-fg(\s|$)/)
    expect(on.className).toMatch(/data-\[state=on\]:shadow-/)
    expect(on.className).not.toMatch(/inset-ring-accent|text-accent-text/)
    expect(on.className).toMatch(/forced-colors:data-\[state=on\]:bg-\[Highlight\]/)
    expect(on.className).toMatch(/focus-visible:-outline-offset-2/)
  })
})

describe('Switch', () => {
  it('has an off-state track that is not the low-contrast border color, and a forced-colors outline', () => {
    render(<Switch checked={false} onCheckedChange={() => {}} label="Sounds" />)
    const sw = screen.getByRole('switch', { name: 'Sounds' })
    expect(sw).toHaveClass('bg-fg-subtle')
    expect(sw.className).not.toMatch(/bg-border-strong/)
    expect(sw.className).toMatch(/forced-colors:border-\[ButtonText\]/)
  })

  it('can point at a visible hint with aria-describedby', () => {
    render(
      <>
        <Switch checked onCheckedChange={() => {}} label="Compact" describedBy="compact-hint" />
        <p id="compact-hint">Less space between messages.</p>
      </>,
    )
    expect(screen.getByRole('switch', { name: 'Compact' })).toHaveAccessibleDescription('Less space between messages.')
  })
})

describe('Tabs', () => {
  it('names the tab list when asked, and the panel keeps a visible focus ring (Radix makes it a tab stop)', () => {
    render(
      <Tabs
        ariaLabel="Node settings"
        items={[
          { value: 'a', label: 'General', content: <p>General panel</p> },
          { value: 'b', label: 'Devices', content: <p>Devices panel</p> },
        ]}
      />,
    )
    expect(screen.getByRole('tablist', { name: 'Node settings' })).toBeInTheDocument()
    const panel = screen.getByRole('tabpanel')
    expect(panel).toHaveAttribute('tabindex', '0')
    expect(panel.className).not.toMatch(/outline-none/)
    expect(panel.className).toMatch(/focus-visible:-outline-offset-2/)
  })
})
