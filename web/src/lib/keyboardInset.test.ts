// 软键盘高度的跟踪：只在可视区域被盖掉一大截、且没有双指放大时才写 data-keyboard。
import { afterEach, describe, expect, it } from 'vitest'
import { installKeyboardInset, keyboardInset } from './keyboardInset'

class FakeViewport extends EventTarget {
  height = 800
  offsetTop = 0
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
  afterEach(() => stop())

  function setup(): FakeViewport {
    const vv = new FakeViewport()
    Object.defineProperty(root, 'clientHeight', { configurable: true, value: 800 })
    const win = {
      visualViewport: vv,
      document,
      requestAnimationFrame: (cb: FrameRequestCallback) => {
        cb(0)
        return 0
      },
      cancelAnimationFrame: () => {},
    } as unknown as Window
    stop = installKeyboardInset(win)
    return vv
  }

  it('writes the visual viewport size while the keyboard is up and clears it afterwards', () => {
    const vv = setup()
    expect(root.dataset.keyboard).toBeUndefined()

    vv.height = 460
    vv.offsetTop = 120
    vv.dispatchEvent(new Event('resize'))
    expect(root.dataset.keyboard).toBe('open')
    expect(root.style.getPropertyValue('--vv-height')).toBe('460px')
    expect(root.style.getPropertyValue('--vv-top')).toBe('120px')

    vv.offsetTop = 40
    vv.dispatchEvent(new Event('scroll'))
    expect(root.style.getPropertyValue('--vv-top')).toBe('40px')

    vv.height = 800
    vv.offsetTop = 0
    vv.dispatchEvent(new Event('resize'))
    expect(root.dataset.keyboard).toBeUndefined()
    expect(root.style.getPropertyValue('--vv-height')).toBe('')
  })

  it('stopping removes the listeners and the attribute', () => {
    const vv = setup()
    vv.height = 460
    vv.dispatchEvent(new Event('resize'))
    stop()
    expect(root.dataset.keyboard).toBeUndefined()
    vv.dispatchEvent(new Event('resize'))
    expect(root.dataset.keyboard).toBeUndefined()
  })
})
