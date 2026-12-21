import { afterEach, beforeEach, expect, it, vi } from 'vitest'

async function freshPrefs(value: string | null) {
  if (value !== null) localStorage.setItem('anycon.prefs', value)
  vi.resetModules()
  return (await import('./prefs')).usePrefs
}

beforeEach(() => localStorage.clear())
afterEach(() => localStorage.clear())

it('preserves an older appearance and defaults its palette to Classic', async () => {
  const prefs = await freshPrefs(JSON.stringify({ state: { theme: 'dark', fontSize: 'sm', compact: true, language: 'zh' }, version: 1 }))
  expect(prefs.getState()).toMatchObject({ theme: 'dark', palette: 'default', fontSize: 'sm', compact: true, language: 'zh' })
})

it('hydrates a saved palette independently from the color mode', async () => {
  const prefs = await freshPrefs(JSON.stringify({ state: { theme: 'light', palette: 'paper' }, version: 1 }))
  expect(prefs.getState()).toMatchObject({ theme: 'light', palette: 'paper' })
})

it.each([
  null,
  'null',
  '{',
  JSON.stringify({ state: { theme: 'auto', palette: '__proto__', fontSize: 'xl', compact: 'false' }, version: 1 }),
  JSON.stringify({ state: { theme: 'dark', palette: 'iris', fontSize: 'lg', compact: true }, version: 2 }),
])('uses the default appearance for missing, malformed or unsupported preference values (%s)', async (value) => {
  const prefs = await freshPrefs(value)
  expect(prefs.getState()).toMatchObject({ theme: 'system', palette: 'default', fontSize: 'md', compact: false })
})

it('uses readable preferences when localStorage writes are denied', async () => {
  localStorage.setItem('anycon.prefs', JSON.stringify({ state: { theme: 'dark', palette: 'paper' }, version: 1 }))
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('writes denied') })
  vi.spyOn(console, 'warn').mockImplementation(() => {})
  const prefs = await freshPrefs(null)
  expect(prefs.getState()).toMatchObject({ theme: 'dark', palette: 'paper' })
  prefs.getState().set({ palette: 'iris' })
  expect(prefs.getState().palette).toBe('iris')
})
