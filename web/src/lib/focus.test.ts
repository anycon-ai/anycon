// 提交失败后把焦点放回输入框：焦点丢了或还在表单里才移，用户去了别处不抢。
import { afterEach, describe, expect, it } from 'vitest'
import { focusAfterFailure } from './focus'

afterEach(() => {
  document.body.innerHTML = ''
})

function form(): { input: HTMLInputElement; button: HTMLButtonElement; outside: HTMLButtonElement } {
  document.body.innerHTML = '<form><input id="i" /><button id="b" type="submit">Go</button></form><button id="o">Elsewhere</button>'
  return {
    input: document.getElementById('i') as HTMLInputElement,
    button: document.getElementById('b') as HTMLButtonElement,
    outside: document.getElementById('o') as HTMLButtonElement,
  }
}

describe('focusAfterFailure', () => {
  it('takes focus back from <body> (the submit button was disabled while waiting)', () => {
    const { input } = form()
    expect(document.activeElement).toBe(document.body)
    focusAfterFailure(input)
    expect(document.activeElement).toBe(input)
  })

  it('moves focus from another control in the same form', () => {
    const { input, button } = form()
    button.focus()
    focusAfterFailure(input)
    expect(document.activeElement).toBe(input)
  })

  it('leaves focus alone when the user has moved on to something outside the form', () => {
    const { input, outside } = form()
    outside.focus()
    focusAfterFailure(input)
    expect(document.activeElement).toBe(outside)
  })

  it('does nothing for a missing or detached element', () => {
    const { input } = form()
    focusAfterFailure(null)
    input.remove()
    focusAfterFailure(input)
    expect(document.activeElement).toBe(document.body)
  })
})
