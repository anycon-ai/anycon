import { afterEach, describe, expect, it } from 'vitest'
import { overlayOpen } from './useInboxKeys'

function add(attrs: Record<string, string>): HTMLElement {
  const el = document.createElement('div')
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v)
  document.body.appendChild(el)
  return el
}

describe('overlayOpen', () => {
  afterEach(() => document.body.replaceChildren())

  it('is true while a dialog, alert dialog or menu is open', () => {
    expect(overlayOpen()).toBe(false)
    for (const role of ['dialog', 'alertdialog', 'menu']) {
      const el = add({ role, 'data-state': 'open' })
      expect(overlayOpen()).toBe(true)
      el.remove()
    }
  })

  it('ignores the inbox’s own detail drawer', () => {
    add({ role: 'dialog', class: 'inbox-overlay', 'data-state': 'open' })
    expect(overlayOpen()).toBe(false)
  })

  it('ignores an overlay that is closed and only still mounted for its exit animation', () => {
    add({ role: 'menu', 'data-state': 'closed' })
    add({ role: 'dialog', 'data-state': 'closed' })
    expect(overlayOpen()).toBe(false)
  })
})
