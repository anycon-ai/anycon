import { describe, expect, it } from 'vitest'
import { abortable } from './makeWay'

describe('abortable', () => {
  it('aborts the requests sent so far and leaves later ones alone', () => {
    const network = abortable()
    const before = network.signal()
    expect(before.aborted).toBe(false)
    network.abort()
    expect(before.aborted).toBe(true)
    expect(network.signal().aborted).toBe(false)
  })
})
