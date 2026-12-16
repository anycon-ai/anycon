import { act, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { toast, TOAST_MS, TOAST_RESUME_MIN_MS, useUi } from '@/stores/ui'
import { Toaster } from './Toaster'

beforeEach(() => useUi.setState({ toasts: [] }))

const item = (text: string): HTMLElement => screen.getByText(text, { selector: 'li span' }).closest('li')!

describe('Toaster', () => {
  it('shows a toast with an action button; clicking it runs the action and dismisses the toast', async () => {
    const run = vi.fn()
    const user = userEvent.setup()
    render(<Toaster />)
    act(() => toast.info('Password unlock is locked.', { label: 'Review', run }))
    expect(item('Password unlock is locked.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Review' }))
    expect(run).toHaveBeenCalledTimes(1)
    expect(useUi.getState().toasts).toHaveLength(0)
  })

  it('plain toasts have no action button', () => {
    render(<Toaster />)
    act(() => toast.success('Saved'))
    expect(screen.queryByRole('button', { name: 'Review' })).toBeNull()
  })

  it('lives in a named region; the toasts themselves are not live regions', () => {
    render(<Toaster />)
    act(() => toast.error('Could not save.'))
    const region = screen.getByRole('region', { name: 'Notifications' })
    expect(within(region).getByText('Could not save.')).toBeInTheDocument()
    expect(region.querySelector('[aria-live], [role="alert"], [role="status"]')).toBeNull()
    expect(region).not.toHaveAttribute('aria-live')
  })

  it('announces only the text (plus “actions available”), never the button names; errors go to the assertive region', () => {
    render(<Toaster />)
    act(() => toast.info('Moved to garage.', { label: 'Undo', run: () => {} }))
    act(() => toast.error('Could not save.'))
    const polite = screen.getByTestId('toast-live')
    const urgent = screen.getByTestId('toast-live-urgent')
    expect(polite).toHaveAttribute('aria-live', 'polite')
    expect(urgent).toHaveAttribute('aria-live', 'assertive')
    expect(polite).toHaveTextContent(/^Moved to garage\. Actions available\.$/)
    expect(polite).not.toHaveTextContent(/Undo|Dismiss/)
    expect(urgent).toHaveTextContent(/^Could not save\.$/)
  })

  it('a repeat is announced again as a new node, but only one copy is shown', () => {
    render(<Toaster />)
    act(() => toast.success('Saved'))
    const first = screen.getByTestId('toast-live').querySelector('p')
    expect(first).not.toBeNull()
    act(() => toast.success('Saved'))
    const paragraphs = screen.getByTestId('toast-live').querySelectorAll('p')
    expect(paragraphs).toHaveLength(1)
    expect(paragraphs[0]).not.toBe(first) // 新节点：读屏软件会把重复的提示再播报一遍
    expect(useUi.getState().toasts).toHaveLength(1)
  })

  it('uses document.ariaNotify when the browser has it, once per toast, instead of the live regions', () => {
    const ariaNotify = vi.fn()
    Object.defineProperty(document, 'ariaNotify', { value: ariaNotify, configurable: true })
    try {
      const { rerender } = render(<Toaster />)
      act(() => toast.info('Moved to garage.', { label: 'Undo', run: () => {} }))
      act(() => toast.error('Could not save.'))
      rerender(<Toaster />)
      expect(ariaNotify.mock.calls).toEqual([
        ['Moved to garage. Actions available.', { priority: 'normal' }],
        ['Could not save.', { priority: 'high' }],
      ])
      expect(screen.getByTestId('toast-live')).toBeEmptyDOMElement()
      expect(screen.getByTestId('toast-live-urgent')).toBeEmptyDOMElement()
    } finally {
      delete (document as { ariaNotify?: unknown }).ariaNotify
    }
  })

  describe('exit animation', () => {
    // jsdom 不跑 CSS：假装关掉的那条挂着退场动画（index.css 的 .anim-toast[data-state='closed']）
    const realStyle = window.getComputedStyle
    beforeEach(() => {
      vi.spyOn(window, 'getComputedStyle').mockImplementation((el, pseudo) => {
        const style = realStyle(el, pseudo)
        if (el instanceof HTMLElement && el.dataset.state === 'closed') return { ...style, animationName: 'anycon-fade-out' } as CSSStyleDeclaration
        return style
      })
    })
    afterEach(() => vi.restoreAllMocks())
    // jsdom 没有 AnimationEvent，React 在这里听的是带前缀的 webkitAnimationEnd（浏览器里是 animationend）
    const endAnimation = (el: Element): void => {
      act(() => {
        el.dispatchEvent(new Event('webkitAnimationEnd', { bubbles: true }))
      })
    }

    it('a dismissed toast stays in place, closed and inert, until its exit animation ends; the others keep their order', () => {
      render(<Toaster />)
      act(() => {
        toast.info('first')
        toast.info('second')
        toast.info('third')
      })
      act(() => useUi.getState().dismiss(useUi.getState().toasts[1]!.id))
      const texts = (): (string | undefined)[] => screen.getAllByRole('listitem', { hidden: true }).map((li) => li.querySelector('span')?.textContent ?? undefined)
      expect(texts()).toEqual(['first', 'second', 'third'])
      const leaving = item('second')
      expect(leaving).toHaveAttribute('data-state', 'closed')
      expect(leaving).toHaveAttribute('inert')
      expect(item('first')).toHaveAttribute('data-state', 'open')
      // 播完才拿掉；里面元素冒上来的 animationend 不算
      endAnimation(within(leaving).getByRole('button', { hidden: true, name: 'Dismiss' }))
      expect(leaving).toBeInTheDocument()
      endAnimation(leaving)
      expect(screen.queryByText('second', { selector: 'li span' })).toBeNull()
      expect(texts()).toEqual(['first', 'third'])
    })
  })

  describe('timing', () => {
    beforeEach(() => vi.useFakeTimers())
    afterEach(() => vi.useRealTimers())

    it('goes away by itself: plain, error and with an action each after their own time', () => {
      render(<Toaster />)
      act(() => {
        toast.success('Saved')
        toast.error('Failed')
        toast.info('Moved.', { label: 'Undo', run: () => {} })
      })
      act(() => void vi.advanceTimersByTime(TOAST_MS.plain))
      expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['Failed', 'Moved.'])
      act(() => void vi.advanceTimersByTime(TOAST_MS.error - TOAST_MS.plain))
      expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['Moved.'])
      act(() => void vi.advanceTimersByTime(TOAST_MS.action - TOAST_MS.error))
      expect(useUi.getState().toasts).toEqual([])
    })

    it('waits while the pointer rests on a toast, then continues with the time that was left', () => {
      render(<Toaster />)
      act(() => toast.success('Saved'))
      act(() => void vi.advanceTimersByTime(TOAST_MS.plain - 2000))
      fireEvent.pointerEnter(item('Saved'))
      act(() => void vi.advanceTimersByTime(60_000))
      expect(useUi.getState().toasts).toHaveLength(1)
      fireEvent.pointerLeave(item('Saved'))
      act(() => void vi.advanceTimersByTime(1999))
      expect(useUi.getState().toasts).toHaveLength(1)
      act(() => void vi.advanceTimersByTime(1))
      expect(useUi.getState().toasts).toHaveLength(0)
    })

    it('waits while focus is in a toast (a keyboard user tabbing to “Undo” does not lose it), with a short minimum after', () => {
      render(
        <>
          <button type="button">Elsewhere</button>
          <Toaster />
        </>,
      )
      act(() => toast.info('Moved.', { label: 'Undo', run: () => {} }))
      act(() => void vi.advanceTimersByTime(TOAST_MS.action - 100))
      act(() => screen.getByRole('button', { name: 'Undo' }).focus())
      act(() => void vi.advanceTimersByTime(60_000))
      expect(useUi.getState().toasts).toHaveLength(1)
      act(() => screen.getByRole('button', { name: 'Elsewhere' }).focus())
      act(() => void vi.advanceTimersByTime(TOAST_RESUME_MIN_MS - 1))
      expect(useUi.getState().toasts).toHaveLength(1)
      act(() => void vi.advanceTimersByTime(1))
      expect(useUi.getState().toasts).toHaveLength(0)
    })

    it('a toast that arrives while paused starts its time only when the pause ends', () => {
      render(<Toaster />)
      act(() => toast.success('First'))
      fireEvent.pointerEnter(item('First'))
      act(() => toast.success('Second'))
      act(() => void vi.advanceTimersByTime(60_000))
      expect(useUi.getState().toasts).toHaveLength(2)
      fireEvent.pointerLeave(item('First'))
      act(() => void vi.advanceTimersByTime(TOAST_MS.plain))
      expect(useUi.getState().toasts).toHaveLength(0)
    })

    it('a toast dismissed under the pointer does not keep the others paused', () => {
      render(<Toaster />)
      act(() => {
        toast.success('First')
        toast.success('Second')
      })
      fireEvent.pointerEnter(item('First'))
      fireEvent.click(within(item('First')).getByRole('button', { name: 'Dismiss' }))
      act(() => void vi.advanceTimersByTime(TOAST_MS.plain))
      expect(useUi.getState().toasts).toHaveLength(0)
    })

    it('waits while the page is hidden', () => {
      const state = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
      try {
        render(<Toaster />)
        act(() => toast.success('Saved'))
        act(() => void document.dispatchEvent(new Event('visibilitychange')))
        act(() => void vi.advanceTimersByTime(60_000))
        expect(useUi.getState().toasts).toHaveLength(1)
        state.mockReturnValue('visible')
        act(() => void document.dispatchEvent(new Event('visibilitychange')))
        act(() => void vi.advanceTimersByTime(TOAST_MS.plain))
        expect(useUi.getState().toasts).toHaveLength(0)
      } finally {
        state.mockRestore()
      }
    })
  })

  describe('focus on dismiss', () => {
    it('moves to the next toast’s dismiss button, and back to where it came from when none are left', async () => {
      const user = userEvent.setup()
      render(
        <>
          <button type="button">Trigger</button>
          <Toaster />
        </>,
      )
      act(() => {
        toast.success('First')
        toast.success('Second')
      })
      await user.click(screen.getByRole('button', { name: 'Trigger' }))
      await user.tab()
      expect(document.activeElement).toBe(within(item('First')).getByRole('button', { name: 'Dismiss' }))
      expect(document.activeElement).toHaveAccessibleDescription('First')
      await user.keyboard('{Enter}')
      expect(document.activeElement).toBe(within(item('Second')).getByRole('button', { name: 'Dismiss' }))
      await user.keyboard('{Enter}')
      expect(useUi.getState().toasts).toHaveLength(0)
      expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Trigger' }))
    })

    it('the action moves focus to the toast above when it was the last one', async () => {
      const user = userEvent.setup()
      render(<Toaster />)
      act(() => {
        toast.success('First')
        toast.info('Second', { label: 'Undo', run: () => {} })
      })
      act(() => screen.getByRole('button', { name: 'Undo' }).focus())
      await user.keyboard('{Enter}')
      expect(document.activeElement).toBe(within(item('First')).getByRole('button', { name: 'Dismiss' }))
    })

    it('does not take focus back when the action put it somewhere else', async () => {
      const user = userEvent.setup()
      render(
        <>
          <input aria-label="Target" />
          <Toaster />
        </>,
      )
      act(() => toast.info('Moved.', { label: 'Open', run: () => screen.getByRole('textbox', { name: 'Target' }).focus() }))
      act(() => screen.getByRole('button', { name: 'Open' }).focus())
      await user.keyboard('{Enter}')
      expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Target' }))
    })

    it('a new toast does not take focus', () => {
      render(
        <>
          <button type="button">Here</button>
          <Toaster />
        </>,
      )
      act(() => screen.getByRole('button', { name: 'Here' }).focus())
      act(() => toast.info('Moved.', { label: 'Undo', run: () => {} }))
      expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Here' }))
    })
  })
})
