// 软键盘高度的跟踪：只在可视区域被盖掉一大截、且没有双指放大时才写 data-keyboard。
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installKeyboardInset, keyboardInset } from './keyboardInset'

class FakeViewport extends EventTarget {
  height = 800
  offsetTop = 0
  pageTop = 0
  scale = 1
}

const vvOf = (v: Partial<FakeViewport>): VisualViewport => Object.assign(new FakeViewport(), v) as unknown as VisualViewport

describe('keyboardInset', () => {
  it('is the part of the layout viewport the visual viewport lost', () => {
    expect(keyboardInset(vvOf({ height: 460 }), 800)).toBe(340)
  })

  it('ignores small differences (toolbars) and pinch zoom', () => {
    expect(keyboardInset(vvOf({ height: 750 }), 800)).toBe(0)
    expect(keyboardInset(vvOf({ height: 400, scale: 2 }), 800)).toBe(0)
    expect(keyboardInset(vvOf({ height: 900 }), 800)).toBe(0)
  })
})

describe('installKeyboardInset', () => {
  const root = document.documentElement
  let stop: () => void = () => {}
  afterEach(() => {
    stop()
    vi.restoreAllMocks()
  })

  function setup(): { vv: FakeViewport; win: Window } {
    const vv = new FakeViewport()
    vi.spyOn(root, 'clientHeight', 'get').mockReturnValue(800)
    const win = Object.assign(new EventTarget(), {
      visualViewport: vv,
      scrollY: 0,
      document,
      requestAnimationFrame: (cb: FrameRequestCallback) => {
        cb(0)
        return 0
      },
      cancelAnimationFrame: () => {},
    }) as unknown as Window
    stop = installKeyboardInset(win)
    return { vv, win }
  }

  it('writes the visual viewport size while the keyboard is up and clears it afterwards', () => {
    const { vv } = setup()
    expect(root.dataset.keyboard).toBeUndefined()

    vv.height = 460
    vv.pageTop = 120
    vv.dispatchEvent(new Event('resize'))
    expect(root.dataset.keyboard).toBe('open')
    expect(root.style.getPropertyValue('--vv-height')).toBe('460px')
    expect(root.style.getPropertyValue('--vv-top')).toBe('120px')

    vv.pageTop = 40
    vv.dispatchEvent(new Event('scroll'))
    expect(root.style.getPropertyValue('--vv-top')).toBe('40px')

    vv.height = 800
    vv.pageTop = 0
    vv.dispatchEvent(new Event('resize'))
    expect(root.dataset.keyboard).toBeUndefined()
    expect(root.style.getPropertyValue('--vv-height')).toBe('')
  })

  it('tracks document scrolling after the keyboard resize even when offsetTop stays put', () => {
    const { vv, win } = setup()
    vv.height = 384
    vv.offsetTop = 232
    vv.pageTop = 232
    vv.dispatchEvent(new Event('resize'))
    Object.defineProperty(win, 'scrollY', { value: 330 })
    win.dispatchEvent(new Event('scroll'))
    expect(root.style.getPropertyValue('--vv-top')).toBe('330px')
    vv.pageTop = 330
    vv.dispatchEvent(new Event('scroll'))
    expect(root.style.getPropertyValue('--vv-top')).toBe('330px')
    expect(root.style.getPropertyValue('--vv-height')).toBe('384px')
  })

  it('keeps the pre-keyboard height on iOS when both viewports shrink during editing', () => {
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('iPhone')
    const { vv, win } = setup()
    const input = document.createElement('textarea')
    document.body.append(input)
    try {
      input.focus()
      vi.spyOn(root, 'clientHeight', 'get').mockReturnValue(383)
      vv.height = 383
      vv.pageTop = 98
      win.dispatchEvent(new Event('resize'))
      vv.dispatchEvent(new Event('scroll'))
      expect(root.dataset.keyboard).toBe('open')
      expect(root.style.getPropertyValue('--vv-height')).toBe('383px')
      expect(root.style.getPropertyValue('--vv-top')).toBe('98px')

      // 横过来后不能再拿竖屏的高度当基准。
      vi.spyOn(root, 'clientWidth', 'get').mockReturnValue(874)
      win.dispatchEvent(new Event('resize'))
      expect(root.dataset.keyboard).toBeUndefined()
    } finally {
      input.remove()
    }
  })

  it('leaves a layout resize to Android even when the input has focus', () => {
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('Android')
    const { vv, win } = setup()
    const input = document.createElement('textarea')
    document.body.append(input)
    try {
      input.focus()
      vi.spyOn(root, 'clientHeight', 'get').mockReturnValue(383)
      vv.height = 383
      win.dispatchEvent(new Event('resize'))
      expect(root.dataset.keyboard).toBeUndefined()
    } finally {
      input.remove()
    }
  })

  it('stopping removes the listeners and the attribute', () => {
    const { vv, win } = setup()
    vv.height = 460
    vv.dispatchEvent(new Event('resize'))
    stop()
    expect(root.dataset.keyboard).toBeUndefined()
    vv.dispatchEvent(new Event('resize'))
    win.dispatchEvent(new Event('scroll'))
    expect(root.dataset.keyboard).toBeUndefined()
  })
})
