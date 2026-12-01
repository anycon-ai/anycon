// 连接图的纯逻辑：画面里有哪些部件，配对进度怎么一步步追上去（spec/web.md § 4.2.1）。
import { describe, expect, it } from 'vitest'
import { SCENES, delayOf, nextView, pairView, partsOf } from './diagram'

describe('pairView', () => {
  it('draws checking pair.ack the same as confirming, and passes the rest through', () => {
    expect(pairView('verifying')).toBe('confirming')
    expect(pairView('confirming')).toBe('confirming')
    expect(pairView('handshaking')).toBe('handshaking')
    expect(pairView('idle')).toBe('idle')
    expect(pairView('error')).toBe('error')
  })
})

describe('nextView', () => {
  it('walks one step at a time toward a later phase', () => {
    expect(nextView('connecting', 'done')).toBe('deriving')
    expect(nextView('deriving', 'done')).toBe('matching')
    expect(nextView('confirming', 'done')).toBe('done')
  })

  it('starts the walk at "connecting" from idle or a previous failure', () => {
    expect(nextView('idle', 'handshaking')).toBe('connecting')
    expect(nextView('error', 'deriving')).toBe('connecting')
  })

  it('jumps straight to idle or an error, and to an earlier phase when pairing starts over', () => {
    expect(nextView('handshaking', 'error')).toBe('error')
    expect(nextView('done', 'idle')).toBe('idle')
    expect(nextView('done', 'connecting')).toBe('connecting')
  })

  it('stays put once it has caught up', () => {
    expect(nextView('matching', 'matching')).toBe('matching')
  })
})

describe('partsOf', () => {
  it('shows the outcome while idle: the channel to come and a card waiting for approval', () => {
    expect([...partsOf('idle')].sort()).toEqual(['card', 'led', 'preview'])
  })

  it('lights the end-to-end channel only once pairing is done', () => {
    for (const v of ['connecting', 'deriving', 'matching', 'handshaking', 'confirming', 'error'] as const) expect(partsOf(v).has('tunnel')).toBe(false)
    expect(partsOf('done').has('tunnel')).toBe(true)
  })

  it('keeps the pairing code away from the hub: it travels along its own arc in the explainer', () => {
    const derive = partsOf('derive')
    expect(derive.has('codeArc')).toBe(true)
    expect(derive.has('pulseA') && derive.has('pulseB')).toBe(true)
  })

  it('has a picture for every explainer scene, in order', () => {
    expect(SCENES).toEqual(['install', 'code', 'derive', 'handshake', 'use'])
    for (const s of SCENES) expect(partsOf(s).size).toBeGreaterThan(0)
  })

  it('staggers parts inside a scene, and defaults to no delay', () => {
    expect(delayOf('handshake', 'tunnel')).toBeGreaterThan(0)
    expect(delayOf('done', 'tunnel')).toBe(0)
  })
})
