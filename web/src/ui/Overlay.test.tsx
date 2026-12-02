import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { Dialog, Drawer, Sheet } from './Overlay'

describe('Overlay', () => {
  it.each([
    ['Dialog', (onOpenChange: (open: boolean) => void) => <Dialog open onOpenChange={onOpenChange} title="Rename"><input aria-label="Name" /></Dialog>],
    ['Drawer', (onOpenChange: (open: boolean) => void) => <Drawer side="left" open onOpenChange={onOpenChange} title="Menu"><input aria-label="Name" /></Drawer>],
    ['Sheet', (onOpenChange: (open: boolean) => void) => <Sheet open onOpenChange={onOpenChange} title="Options"><input aria-label="Name" /></Sheet>],
  ])('%s: Escape while an input method is composing cancels the composition, not the overlay', (_name, make) => {
    const onOpenChange = vi.fn()
    render(make(onOpenChange))
    const input = screen.getByRole('textbox', { name: 'Name' })
    // Chrome / Firefox：组字中的 keydown 带 isComposing
    fireEvent.keyDown(input, { key: 'Escape', isComposing: true })
    // Safari：先结束组字，keydown 的 keyCode 是 229
    fireEvent.keyDown(input, { key: 'Escape', keyCode: 229 })
    expect(onOpenChange).not.toHaveBeenCalled()
    fireEvent.keyDown(input, { key: 'Escape' })
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('the Sheet close button is visible, not screen-reader-only', () => {
    render(
      <Sheet open onOpenChange={() => {}} title="Options" closeLabel="Close">
        <p>Body</p>
      </Sheet>,
    )
    const close = screen.getByRole('button', { name: 'Close' })
    expect(close).not.toHaveClass('sr-only')
    expect(close.querySelector('svg')).not.toBeNull()
  })

  it('drawers and the sheet keep clear of a landscape notch: the side touching the screen edge pads by the safe area', () => {
    const { unmount } = render(
      <Drawer side="left" open onOpenChange={() => {}} title="Menu">
        <p>Body</p>
      </Drawer>,
    )
    expect(screen.getByRole('dialog')).toHaveClass('pl-safe')
    expect(screen.getByRole('dialog')).not.toHaveClass('pr-safe')
    unmount()
    render(
      <Sheet open onOpenChange={() => {}} title="Options" closeLabel="Close">
        <p>Body</p>
      </Sheet>,
    )
    // 和 p-4 取较大值，没有刘海时还是 p-4
    expect(screen.getByRole('dialog')).toHaveClass('p-4', 'pl-safe-4', 'pr-safe-4', 'pb-safe-4')
    expect(screen.getByRole('button', { name: 'Close' }).className).toMatch(/right-\[max\(--spacing\(2\),env\(safe-area-inset-right/)
  })

  it('close buttons get a 44px hit area on coarse pointers', () => {
    render(
      <Dialog open onOpenChange={() => {}} title="Rename" closeLabel="Close">
        <p>Body</p>
      </Dialog>,
    )
    expect(screen.getByRole('button', { name: 'Close' }).className).toMatch(/pointer-coarse:after:-inset-2/)
  })
})
